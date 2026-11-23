//! Wires: the `inout` ports of a module and its wire list, beside the graph.
//!
//! The model is the attach list of the Word IR (`sc_word::attach`) at the level of single
//! bits. A pad wire passes through the hierarchy and is read and driven by nothing in the
//! design. A module has `inout` port bits ([`BitPortDir::Inout`]),
//! which are not nodes and have no value, and a list of wires. A wire is one bit: its name and
//! its members. A member is one bit of an `inout` port of the module, an `inout` pin of a
//! cell or an instance, the output bit that drives the wire, or an input pin of a cell that
//! reads it (a load, whose operand is the constant placeholder `0`). The graph does not
//! change: a bit is in the graph or on a wire, never both, so no node reads a wire.
//!
//! The tables are flat columns like the rest of the IR; the wires of a module are found from
//! the rows of the module.

use sc_db::Column;
use sc_db::occurrence::{HierSource, occurrences};

use crate::ids::{BInstId, BPortId, CellId, NodeId};

/// The kind codes of a member in the tables, pinned by the checkpoint.
pub(crate) const MEMBER_PORT: u8 = 0;
pub(crate) const MEMBER_CELL_PIN: u8 = 1;
pub(crate) const MEMBER_INST_PIN: u8 = 2;
pub(crate) const MEMBER_DRIVE: u8 = 3;
pub(crate) const MEMBER_LOAD: u8 = 4;

/// One bit of what is on a wire.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum WireMember {
    /// An `inout` port bit of the module itself.
    Port(BPortId),
    /// The `inout` pin of a fixed cell, by its pin index in the master.
    CellPin {
        /// The cell.
        cell: CellId,
        /// The pin of its master.
        pin: u16,
    },
    /// An `inout` port bit of the callee of an instance.
    InstPin {
        /// The instance.
        inst: BInstId,
        /// The `inout` port bit of the callee.
        port: BPortId,
    },
    /// The output node of a cell or instance that drives the wire.
    Drive(NodeId),
    /// An input pin of a fixed cell that reads the wire: the input at this position of the
    /// cell. Its operand is the constant `0`, a placeholder that nothing fills.
    Load {
        /// The cell.
        cell: CellId,
        /// The position among the inputs of the cell.
        input: u32,
    },
}

/// One wire of a module: a bit and what is on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wire<'a> {
    /// The name: the name of the wire in the Word IR, with the bit when the entry had more
    /// than one.
    pub name: &'a str,
    /// The members, in the order they were added.
    pub members: Vec<WireMember>,
}

/// The wire tables.
#[derive(Clone, Debug, Default)]
pub(crate) struct WireTable {
    /// The module of each wire.
    pub module: Column<u32>,
    /// The name of each wire, a string ID.
    pub name: Column<u32>,
    /// Per wire: where its members start and how many there are.
    pub members: Column<[u32; 2]>,
    /// Per member: the kind code.
    pub kind: Column<u8>,
    /// Per member: the port, cell, instance or node.
    pub a: Column<u32>,
    /// Per member: the pin, the callee port or the input position (0 for the others).
    pub b: Column<u32>,
}

impl WireTable {
    /// The members of wire `w`; a row that is not valid is skipped, so a damaged value never
    /// panics here (the verifier reports it).
    pub(crate) fn members_of(&self, w: u32) -> Vec<WireMember> {
        let [start, count] = *self.members.get(w);
        (start..start.saturating_add(count))
            .filter(|i| *i < self.kind.len())
            .filter_map(|i| {
                let (a, b) = (*self.a.get(i), *self.b.get(i));
                Some(match *self.kind.get(i) {
                    MEMBER_PORT => WireMember::Port(BPortId::new(a)),
                    MEMBER_CELL_PIN => WireMember::CellPin {
                        cell: CellId::new(a),
                        pin: u16::try_from(b).ok()?,
                    },
                    MEMBER_INST_PIN => WireMember::InstPin {
                        inst: BInstId::new(a),
                        port: BPortId::new(b),
                    },
                    MEMBER_DRIVE => WireMember::Drive(NodeId::new(a)),
                    MEMBER_LOAD => WireMember::Load {
                        cell: CellId::new(a),
                        input: b,
                    },
                    _ => return None,
                })
            })
            .collect()
    }
}

/// The kind code and the two values of a member.
pub(crate) fn member_row(m: WireMember) -> (u8, u32, u32) {
    match m {
        WireMember::Port(p) => (MEMBER_PORT, p.raw(), 0),
        WireMember::CellPin { cell, pin } => (MEMBER_CELL_PIN, cell.raw(), u32::from(pin)),
        WireMember::InstPin { inst, port } => (MEMBER_INST_PIN, inst.raw(), port.raw()),
        WireMember::Drive(n) => (MEMBER_DRIVE, n.raw(), 0),
        WireMember::Load { cell, input } => (MEMBER_LOAD, cell.raw(), input),
    }
}

// ---- flattening of the wires ----

use std::collections::BTreeMap;

use sc_core::id::LibCellId;

use crate::ids::{BModuleId, BStrId};
use crate::ir::BitIr;
use crate::kind::{BitPortDir, NodeKind};

impl BitIr {
    /// The wires of the design below `top`, flattened: the wires of the instance tree merged
    /// through the `inout` ports of the modules between, bit by bit. Each result is one wire
    /// and lists its leaves: the `inout` port bits of `top`, the `inout` pins of cells, the
    /// output bits that drive a wire and the loads. A leaf is named from the top, an instance
    /// path with `.` and then the port bit or the pin; `pin_name` gives the name of a master
    /// pin of a library cell, in the form `name[bit]` (the Word IR names the pin of a cell by
    /// the port and the bit). The groups are sorted. It is `sc_word::WordIr::flat_wires` on
    /// the Bit IR the Word IR was lowered to.
    ///
    /// # Panics
    /// Panics when `top` is not a module of this value.
    #[must_use]
    pub fn flat_wires(
        &self,
        top: BModuleId,
        pin_name: &dyn Fn(LibCellId, u16) -> String,
    ) -> Vec<Vec<String>> {
        let mut uf = FlatNodes::default();
        // The occurrences of the one walk, each flattened at its path from the top. There is no
        // limit on the depth; an instance of a module on its own path adds nothing (the
        // verifier reports it).
        let occ = occurrences(&self.hier(top));
        for o in 0..occ.len() as u32 {
            let path = occ.joined(o, ".");
            self.flatten_wires(occ.modules()[o as usize], &path, pin_name, &mut uf);
        }
        uf.groups()
    }

    fn flatten_wires(
        &self,
        m: BModuleId,
        path: &str,
        pin_name: &dyn Fn(LibCellId, u16) -> String,
        uf: &mut FlatNodes,
    ) {
        let port_text = |p: BPortId| {
            format!(
                "{}[{}]",
                self.str(BStrId::new(*self.ports.name.get(p.raw()))),
                self.ports.bit.get(p.raw())
            )
        };
        for w in self.wires_of(m) {
            let mut keys: Vec<(String, bool)> = Vec::new();
            for mem in &w.members {
                match *mem {
                    WireMember::Port(p) => {
                        keys.push((format!("{path}{}", port_text(p)), path.is_empty()));
                    }
                    WireMember::InstPin { inst, port } => {
                        let n = self.str(self.inst_name(inst));
                        keys.push((format!("{path}{n}.{}", port_text(port)), false));
                    }
                    WireMember::CellPin { cell, pin } => {
                        let n = self.str(self.cell_name(cell));
                        let lib = self.cell_libcell(cell);
                        keys.push((format!("{path}{n}.{}", pin_name(lib, pin)), true));
                    }
                    WireMember::Load { cell, input } => {
                        let n = self.str(self.cell_name(cell));
                        let (ins, _) = self.cell_master_pins(cell);
                        let pin = ins.get(input as usize).copied().unwrap_or(u16::MAX);
                        keys.push((
                            format!("{path}{n}.{}", pin_name(self.cell_libcell(cell), pin)),
                            true,
                        ));
                    }
                    WireMember::Drive(node) => {
                        let [row, k] = self.fanins(node).map(crate::lit::Lit::raw);
                        if self.node_kind(node) == NodeKind::CellOut {
                            let cell = CellId::new(row);
                            let n = self.str(self.cell_name(cell));
                            let (_, outs) = self.cell_master_pins(cell);
                            let pin = outs.get(k as usize).copied().unwrap_or(u16::MAX);
                            keys.push((
                                format!("{path}{n}.{}", pin_name(self.cell_libcell(cell), pin)),
                                true,
                            ));
                        } else {
                            let inst = BInstId::new(row);
                            let callee = self.inst_callee(inst);
                            let out = self
                                .ports_of(callee)
                                .into_iter()
                                .filter(|p| *self.ports.dir.get(p.raw()) == BitPortDir::Out)
                                .nth(k as usize);
                            let n = self.str(self.inst_name(inst));
                            let what = out.map_or_else(|| format!("out{k}"), port_text);
                            keys.push((format!("{path}{n}.{what}"), true));
                        }
                    }
                }
            }
            let Some((k0, l0)) = keys.first().cloned() else {
                continue;
            };
            uf.add(&k0, l0);
            for (k, leaf) in keys.iter().skip(1) {
                uf.add(k, *leaf);
                uf.union(&k0, k);
            }
        }
    }
}

/// Union-find over the bit nodes of a flattened wire.
#[derive(Default)]
struct FlatNodes {
    index: BTreeMap<String, usize>,
    names: Vec<(String, bool)>,
    parent: Vec<usize>,
}

impl FlatNodes {
    fn add(&mut self, name: &str, leaf: bool) {
        if self.index.contains_key(name) {
            return;
        }
        let i = self.names.len();
        self.index.insert(name.to_owned(), i);
        self.names.push((name.to_owned(), leaf));
        self.parent.push(i);
    }

    fn find(&mut self, mut i: usize) -> usize {
        while self.parent[i] != i {
            self.parent[i] = self.parent[self.parent[i]];
            i = self.parent[i];
        }
        i
    }

    fn union(&mut self, a: &str, b: &str) {
        let (Some(a), Some(b)) = (self.index.get(a).copied(), self.index.get(b).copied()) else {
            return;
        };
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            self.parent[rb] = ra;
        }
    }

    fn groups(&mut self) -> Vec<Vec<String>> {
        let mut by_root: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        for i in 0..self.names.len() {
            if self.names[i].1 {
                let r = self.find(i);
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
}

/// The instance tree of a [`BitIr`] below one top, as a [`HierSource`]. Every instance is of a
/// module of the value; there are no leaf cells in this tree (cells are not instances).
pub struct BitHier<'a> {
    ir: &'a BitIr,
    top: BModuleId,
}

impl BitIr {
    /// The instance tree below `top`.
    #[must_use]
    pub fn hier(&self, top: BModuleId) -> BitHier<'_> {
        BitHier { ir: self, top }
    }
}

impl HierSource for BitHier<'_> {
    type Module = BModuleId;

    fn tops(&self) -> Vec<BModuleId> {
        vec![self.top]
    }

    fn instances(&self, m: BModuleId) -> Vec<(&str, Option<BModuleId>)> {
        self.ir
            .insts_of(m)
            .into_iter()
            .map(|i| {
                (
                    self.ir.str(self.ir.inst_name(i)),
                    Some(self.ir.inst_callee(i)),
                )
            })
            .collect()
    }
}
