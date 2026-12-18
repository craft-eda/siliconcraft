//! Content digests of Bit IR modules, and the exact compare behind them.
//!
//! Two modules have the same *body* when every field that a pass reads is the same. The body
//! digest is a hash of those fields, and [`BitIr::same_body`] compares the same fields
//! directly. A digest only finds candidates: a collision costs time, never a wrong merge,
//! because [`crate::merge_equal`] merges only what `same_body` confirms.
//!
//! Both read one stream of words per module, written by one routine (`Local`) into a
//! `Sink`: the digest sink hashes the words, the compare sink collects them. So the digest
//! and the compare cannot disagree about which fields count.
//!
//! # The fields of the body
//!
//! Rows are visited in ID order. A reference to another row of the same module is its
//! position among the live rows of that table in the module (its rank), never its global ID.
//! Global IDs, string IDs, dead rows, the generation and the epoch are left out. Names are
//! hashed as text. A library cell is hashed by its ID: the whole Bit IR has one library set, so
//! equal IDs are equal cells (the Bit IR stores no cell name). The name of the module itself is
//! left out: two modules with equal logic and different names have one content.
//!
//! - Header: the number of scopes of the module, and the number of live nodes, ports, cells,
//!   instances, tri-state nodes, wires and scope rows.
//! - Live node (`nodes`): kind code, region tag (its rank by first use in the module, see
//!   below), origin scope, then by kind:
//!   - input: the rank of its port among the ports of the module;
//!   - and, xor: the two fanin literals;
//!   - register, latch, clock gate: the rank of its element, the element kind, the two control
//!     literals (clock and enable), the data literal, the asynchronous and synchronous control
//!     literals, the flags and the name;
//!   - cell output: the rank of its cell and the output pin;
//!   - instance output: the rank of its instance and the output pin.
//! - Port (`ports`, every row, as a port has no live flag): direction code, bit, vector mark,
//!   name, and the driver (a literal for an input and an output, the rank of the tri-state
//!   node for a tri-state output, nothing for an inout). Port order is part of the body.
//! - Live cell (`cells`): kind code, library cell, number of outputs, name, region tag (rank),
//!   origin,
//!   the input literals, the master pins of the inputs and the outputs, then 0 for a cell
//!   that is no boundary pin cell, else 1 (an input of its scope) or 2 (an output), the scope,
//!   the bit and the name of the port.
//! - Live instance (`insts`): name, origin, the input literals. Not its callee: that is in the
//!   content digest and in the compare by identity.
//! - Live tri-state node (`tris`): library cell, enable literal, data literal.
//! - Wire (`wires`, every row): name and members; a member is its kind code and its values
//!   (ranks of ports, cells and instances, the rank of the callee port among the ports of the
//!   callee, a node as a literal, the pin or the input position).
//! - Scope tree (`scope_rows`): for each scope row of the module, the parent scope and the name.
//! - Arithmetic regions (`arith`): for each region of the module, the region tag (rank) and
//!   its role literals in role order.
//! - Datapath regions: the names of the regions are not hashed. A tag is global (a row of the
//!   region table), so it is hashed as its
//!   rank by first use in the module (live nodes in order, then live cells, then the arithmetic
//!   regions, then the parents of regions already ranked), and the region rows are hashed in
//!   rank order: live flag, the arithmetic record (kind, width, parent by rank), the addends
//!   and the boundary nets by role (the raw net IDs are global, so a region with nets only
//!   equals one with the same nets). Two modules lowered with different region IDs are equal
//!   when their regions are.
//!
//! A literal is one word: the constant is the complement bit, a node of the module is its rank
//! plus one, shifted by one, with the complement bit, and an absent literal is `u32::MAX`. A
//! literal or row reference that names no live row of the module (a damaged value, which the
//! verifier reports) is `u32::MAX - 1` and the raw value, so two such values differ.
//!
//! The *content digest* is the body digest, then the content digests of the children in
//! instance order. Two modules with the same body and the same children by content have one
//! content digest.
//!
//! # Parallelism and memory
//!
//! A module with at most [`NODE_CHUNK`] live nodes is one unit; the small modules run in one
//! parallel map through [`Par`]. A larger module is cut by live rank, a chunk for each
//! [`NODE_CHUNK`] live nodes (dead rows decide nothing) and one for the rest; the large
//! modules go one at a time: the rank tables are built, the chunks and the rest run in one
//! parallel map, the tables are dropped. The chunk digests are combined in order, so the result
//! is the same at any thread count. Peak memory is the threads times the largest small unit
//! (four `u32` for each row of the module) plus the tables of one large module. The serial
//! parts are the grouping of the scope rows by module (one pass over the scope table, empty
//! for a design without a flat scope tree), the rank tables of one large module at a time
//! (linear in that module, while its chunks are hashed in parallel) and the walk of `by_depth`.
//! Contents are computed bottom up, one parallel map per depth.

use std::collections::BTreeMap;

use sc_core::digest::Digest;
use sc_db::occurrence::{HierSource, by_depth};
use sc_db::tables::DpRegionTable;

use crate::flat::Par;
use crate::ids::{BModuleId, NONE};
use crate::ir::{BitIr, ModRows};
use crate::kind::{BitPortDir, NodeKind};
use crate::wires::{MEMBER_CELL_PIN, MEMBER_DRIVE, MEMBER_INST_PIN, MEMBER_LOAD, MEMBER_PORT};

/// Node rows hashed in one unit of work.
pub const NODE_CHUNK: usize = 65_536;

/// A word that stands for a reference to no live row of the module.
const UNRESOLVED: u32 = u32::MAX - 1;

/// The digests of every module of a Bit IR, indexed by [`BModuleId`]. Dead modules have zeros.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleDigests {
    /// The digest of the body of each module (see the module documentation for its fields).
    pub body: Vec<[u8; 32]>,
    /// The digest of the content of each module: its body and the contents of its children in
    /// instance order.
    pub content: Vec<[u8; 32]>,
}

/// Where the words of a module go: a hash, or a list to compare.
pub(crate) trait Sink {
    fn word(&mut self, v: u32);
    fn text(&mut self, s: &str);
}

impl Sink for Digest {
    fn word(&mut self, v: u32) {
        self.u32(v);
    }
    fn text(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }
}

impl Sink for Vec<u32> {
    fn word(&mut self, v: u32) {
        self.push(v);
    }
    fn text(&mut self, s: &str) {
        self.push(u32::try_from(s.len()).unwrap_or(UNRESOLVED));
        self.extend(s.bytes().map(u32::from));
    }
}

/// The ranks of the live rows of one module, for the references between its rows.
pub(crate) struct Local<'a> {
    ir: &'a BitIr,
    rows: &'a ModRows,
    dp: &'a DpRegionTable,
    node_rank: Vec<u32>,
    cell_rank: Vec<u32>,
    inst_rank: Vec<u32>,
    tri_rank: Vec<u32>,
    /// (element row, rank in node order), sorted by element row.
    seq_rank: Vec<(u32, u32)>,
    /// The scope rows of the module, in row order.
    scope_rows: &'a [u32],
    /// The regions of the module in rank order (raw IDs), and (raw ID, rank) sorted by ID.
    regions: Vec<u32>,
    region_rank: Vec<(u32, u32)>,
    /// The row position of the first live node of each chunk of [`NODE_CHUNK`] live nodes.
    starts: Vec<usize>,
}

/// The rank of each live row of `list` (`NONE` for a dead one), for a flag column.
fn live_ranks(list: &[u32], alive: impl Fn(u32) -> bool) -> Vec<u32> {
    let mut n = 0u32;
    list.iter()
        .map(|&i| {
            if alive(i) {
                n += 1;
                n - 1
            } else {
                NONE
            }
        })
        .collect()
}

/// The rank of row `id` of `list` in `ranks`, if it is a live row of the list.
fn rank_in(list: &[u32], ranks: &[u32], id: u32) -> Option<u32> {
    let k = list.binary_search(&id).ok()?;
    ranks.get(k).copied().filter(|&r| r != NONE)
}

impl<'a> Local<'a> {
    pub(crate) fn new(
        ir: &'a BitIr,
        m: BModuleId,
        scope_rows: &'a [u32],
        dp: &'a DpRegionTable,
    ) -> Local<'a> {
        fn add(regions: &mut Vec<u32>, seen: &mut BTreeMap<u32, u32>, r: u32) {
            seen.entry(r).or_insert_with(|| {
                regions.push(r);
                u32::try_from(regions.len() - 1).unwrap_or(NONE)
            });
        }
        let rows = ir.rows_of(m);
        let node_rank = live_ranks(&rows.nodes, |i| *ir.nodes.alive.get(i));
        let cell_rank = live_ranks(&rows.cells, |i| *ir.cells.alive.get(i));
        let starts: Vec<usize> = node_rank
            .iter()
            .enumerate()
            .filter(|&(_, &r)| r != NONE && (r as usize).is_multiple_of(NODE_CHUNK))
            .map(|(k, _)| k)
            .collect();
        let mut regions: Vec<u32> = Vec::new();
        let mut seen: BTreeMap<u32, u32> = BTreeMap::new();
        for (k, &i) in rows.nodes.iter().enumerate() {
            if node_rank[k] != NONE
                && let Some(r) = *ir.nodes.dp_region.get(i)
            {
                add(&mut regions, &mut seen, r.raw());
            }
        }
        for (k, &i) in rows.cells.iter().enumerate() {
            if cell_rank[k] != NONE
                && let Some(r) = *ir.cells.dp_region.get(i)
            {
                add(&mut regions, &mut seen, r.raw());
            }
        }
        for (r, _) in ir.arith_regions_of(m) {
            add(&mut regions, &mut seen, r.raw());
        }
        let mut at = 0;
        while at < regions.len() {
            if let Some(rec) = dp.record(sc_core::id::DpRegionId::new(regions[at]))
                && let Some(p) = rec.parent
            {
                add(&mut regions, &mut seen, p.raw());
            }
            at += 1;
        }
        let region_rank: Vec<(u32, u32)> = seen.into_iter().collect();
        let mut seq_rank = Vec::new();
        for (k, &i) in rows.nodes.iter().enumerate() {
            if node_rank[k] != NONE
                && ir.nodes.kind.get(i).is_seq()
                && ir.nodes.fanin.get(i)[0] < ir.seqs.node.len()
            {
                seq_rank.push((ir.nodes.fanin.get(i)[0], node_rank[k]));
            }
        }
        seq_rank.sort_unstable();
        Local {
            ir,
            rows,
            dp,
            node_rank,
            cell_rank,
            inst_rank: live_ranks(&rows.insts, |i| *ir.insts.alive.get(i)),
            tri_rank: live_ranks(&rows.tris, |i| *ir.tris.alive.get(i)),
            seq_rank,
            scope_rows,
            regions,
            region_rank,
            starts,
        }
    }

    /// The number of chunks of live nodes.
    pub(crate) fn chunks(&self) -> usize {
        self.starts.len()
    }

    /// One literal as a word.
    fn lit(&self, s: &mut impl Sink, raw: u32) {
        if raw == NONE {
            s.word(NONE);
            return;
        }
        let (n, c) = (raw >> 1, raw & 1);
        if n == 0 {
            s.word(c);
        } else if let Some(r) = rank_in(&self.rows.nodes, &self.node_rank, n) {
            s.word(((r + 1) << 1) | c);
        } else {
            s.word(UNRESOLVED);
            s.word(raw);
        }
    }

    /// A reference to a row of `list` as its rank.
    fn rowref(s: &mut impl Sink, list: &[u32], ranks: &[u32], id: u32) {
        if let Some(r) = rank_in(list, ranks, id) {
            s.word(r);
        } else {
            s.word(UNRESOLVED);
            s.word(id);
        }
    }

    /// A reference to a port of the module (every port row counts, as a port has no live flag).
    fn port_ref(s: &mut impl Sink, list: &[u32], id: u32) {
        if let Ok(k) = list.binary_search(&id) {
            s.word(u32::try_from(k).unwrap_or(UNRESOLVED));
        } else {
            s.word(UNRESOLVED);
            s.word(id);
        }
    }

    fn string(&self, s: &mut impl Sink, id: u32) {
        if id < self.ir.strings.len() {
            s.text(self.ir.strings.get(id));
        } else {
            s.word(NONE);
            s.word(id);
        }
    }

    /// A region tag as its rank plus one, 0 for none.
    fn region(&self, s: &mut impl Sink, r: Option<sc_core::id::DpRegionId>) {
        s.word(r.map_or(0, |r| self.rank_of_region(r.raw()) + 1));
    }

    fn rank_of_region(&self, raw: u32) -> u32 {
        self.region_rank
            .binary_search_by_key(&raw, |p| p.0)
            .map_or(UNRESOLVED, |k| self.region_rank[k].1)
    }

    /// The rows of the regions of the module, in rank order.
    fn region_rows(&self, s: &mut impl Sink) {
        use sc_core::id::DpRegionId;
        s.word(u32::try_from(self.regions.len()).unwrap_or(NONE));
        for &raw in &self.regions {
            let id = DpRegionId::new(raw);
            if raw >= self.dp.len() {
                s.word(UNRESOLVED);
                continue;
            }
            s.word(u32::from(self.dp.is_alive(id)));
            match self.dp.record(id) {
                None => s.word(0),
                Some(r) => {
                    s.word(1);
                    s.word(r.kind.code());
                    s.word(r.width);
                    s.word(r.parent.map_or(0, |p| self.rank_of_region(p.raw()) + 1));
                }
            }
            let adds = self.dp.addends(id);
            s.word(u32::try_from(adds.len()).unwrap_or(NONE));
            for a in adds {
                use sc_db::dp_region::Ext;
                for f in [a.neg, a.product, a.signed_a, a.signed_b, a.constant] {
                    s.word(u32::from(f));
                }
                s.word(match a.ext {
                    Ext::None => 0,
                    Ext::Zero => 1,
                    Ext::Sign => 2,
                });
                for v in [a.width_a, a.width_b, a.shift] {
                    s.word(v);
                }
            }
            let ports = self.dp.ports(id);
            s.word(u32::try_from(ports.len()).unwrap_or(NONE));
            for (role, net, flag) in ports {
                role_words(s, *role);
                s.word(net.map_or(0, |n| n.raw().wrapping_add(1)));
                s.word(u32::from(*flag));
            }
        }
    }

    /// The live nodes of chunk `c` (see [`Local::chunks`]).
    pub(crate) fn nodes(&self, s: &mut impl Sink, c: usize) {
        let ir = self.ir;
        let from = self.starts[c];
        let to = self
            .starts
            .get(c + 1)
            .copied()
            .unwrap_or(self.rows.nodes.len());
        for k in from..to {
            if self.node_rank[k] == NONE {
                continue;
            }
            let i = self.rows.nodes[k];
            let kind = *ir.nodes.kind.get(i);
            let [f0, f1] = *ir.nodes.fanin.get(i);
            s.word(u32::from(kind.code()));
            self.region(s, *ir.nodes.dp_region.get(i));
            s.word(*ir.nodes.origin.get(i));
            match kind {
                NodeKind::Const0 => {}
                NodeKind::Input => Self::port_ref(s, &self.rows.ports, f0),
                NodeKind::And | NodeKind::Xor => {
                    self.lit(s, f0);
                    self.lit(s, f1);
                }
                NodeKind::Dff | NodeKind::Latch | NodeKind::ClockGate => {
                    s.word(f1);
                    self.seq(s, f0);
                }
                NodeKind::CellOut => {
                    Self::rowref(s, &self.rows.cells, &self.cell_rank, f0);
                    s.word(f1);
                }
                NodeKind::InstOut => {
                    Self::rowref(s, &self.rows.insts, &self.inst_rank, f0);
                    s.word(f1);
                }
            }
        }
    }

    fn seq(&self, s: &mut impl Sink, row: u32) {
        let t = &self.ir.seqs;
        let Ok(k) = self.seq_rank.binary_search_by_key(&row, |p| p.0) else {
            s.word(UNRESOLVED);
            s.word(row);
            return;
        };
        s.word(self.seq_rank[k].1);
        s.word(u32::from(t.kind.get(row).code()));
        let [c0, c1] = *t.ctrl.get(row);
        for raw in [
            c0,
            c1,
            *t.data.get(row),
            *t.async_.get(row),
            *t.sync.get(row),
        ] {
            self.lit(s, raw);
        }
        s.word(u32::from(*t.flags.get(row)));
        self.string(s, *t.name.get(row));
    }

    /// Everything of the body except the nodes (see the module documentation).
    pub(crate) fn tail(&self, s: &mut impl Sink, m: BModuleId) {
        let ir = self.ir;
        let rows = self.rows;
        let count = |r: &[u32]| u32::try_from(r.len()).unwrap_or(NONE);
        let live = |ranks: &[u32]| {
            u32::try_from(ranks.iter().filter(|&&r| r != NONE).count()).unwrap_or(NONE)
        };
        s.word(ir.module_scopes(m));
        s.word(live(&self.node_rank));
        s.word(count(&rows.ports));
        s.word(live(&self.cell_rank));
        s.word(live(&self.inst_rank));
        s.word(live(&self.tri_rank));
        s.word(count(&rows.wires));
        s.word(u32::try_from(self.scope_rows.len()).unwrap_or(NONE));
        self.ports(s);
        self.cells(s);
        self.insts(s);
        self.tris(s);
        self.wires(s);
        let t = &ir.scope_rows;
        for &i in self.scope_rows {
            s.word(*t.parent.get(i));
            self.string(s, *t.name.get(i));
            let im = *t.inst_module.get(i);
            if im == NONE {
                s.word(NONE);
            } else {
                self.string(s, im);
            }
        }
        self.region_rows(s);
        // By region rank, so the stream does not depend on the order of the raw region IDs.
        let mut arith: Vec<_> = ir.arith_regions_of(m).collect();
        arith.sort_by_key(|(r, _)| self.rank_of_region(r.raw()));
        for (r, ports) in arith {
            s.word(self.rank_of_region(r.raw()));
            s.word(u32::try_from(ports.len()).unwrap_or(NONE));
            for (role, l) in ports {
                role_words(s, *role);
                self.lit(s, l.raw());
            }
        }
    }

    fn ports(&self, s: &mut impl Sink) {
        let p = &self.ir.ports;
        for &i in &self.rows.ports {
            let dir = *p.dir.get(i);
            s.word(u32::from(dir.code()));
            s.word(*p.bit.get(i));
            s.word(u32::from(*p.vector.get(i)));
            self.string(s, *p.name.get(i));
            match dir {
                BitPortDir::In | BitPortDir::Out => self.lit(s, *p.driver.get(i)),
                BitPortDir::TriOut => {
                    Self::rowref(s, &self.rows.tris, &self.tri_rank, *p.driver.get(i));
                }
                BitPortDir::Inout => {}
            }
        }
    }

    fn cells(&self, s: &mut impl Sink) {
        let (ir, c) = (self.ir, &self.ir.cells);
        for (k, &i) in self.rows.cells.iter().enumerate() {
            if self.cell_rank[k] == NONE {
                continue;
            }
            s.word(u32::from(c.kind.get(i).code()));
            s.word(*c.libcell.get(i));
            s.word(*c.n_out.get(i));
            self.string(s, *c.name.get(i));
            self.region(s, *c.dp_region.get(i));
            s.word(*c.origin.get(i));
            let ins = ir.cell_inputs(crate::ids::CellId::new(i));
            s.word(u32::try_from(ins.len()).unwrap_or(NONE));
            for l in ins {
                self.lit(s, l.raw());
            }
            let (pin_in, pin_out) = ir.cell_master_pins(crate::ids::CellId::new(i));
            for pins in [pin_in, pin_out] {
                s.word(u32::try_from(pins.len()).unwrap_or(NONE));
                for p in pins {
                    s.word(u32::from(p));
                }
            }
            // The row of the table of boundary pin cells: the port, its bit, its direction and whether it is a scalar.
            match ir.pin_cell_of(crate::ids::CellId::new(i)) {
                Some(p) => {
                    s.word(1 + u32::from(p.output) + 2 * u32::from(p.scalar));
                    s.word(p.scope);
                    s.word(p.bit);
                    self.string(s, p.port);
                }
                None => s.word(0),
            }
        }
    }

    fn insts(&self, s: &mut impl Sink) {
        let (ir, t) = (self.ir, &self.ir.insts);
        for (k, &i) in self.rows.insts.iter().enumerate() {
            if self.inst_rank[k] == NONE {
                continue;
            }
            self.string(s, *t.name.get(i));
            s.word(*t.origin.get(i));
            let ins = ir.inst_inputs(crate::ids::BInstId::new(i));
            s.word(u32::try_from(ins.len()).unwrap_or(NONE));
            for l in ins {
                self.lit(s, l.raw());
            }
        }
    }

    fn tris(&self, s: &mut impl Sink) {
        let t = &self.ir.tris;
        for (k, &i) in self.rows.tris.iter().enumerate() {
            if self.tri_rank[k] == NONE {
                continue;
            }
            s.word(*t.cell.get(i));
            self.lit(s, *t.en.get(i));
            self.lit(s, *t.data.get(i));
        }
    }

    fn wires(&self, s: &mut impl Sink) {
        let w = &self.ir.wires;
        for &i in &self.rows.wires {
            self.string(s, *w.name.get(i));
            let [start, count] = *w.members.get(i);
            s.word(count);
            for k in start..start.saturating_add(count) {
                if k >= w.kind.len() {
                    s.word(UNRESOLVED);
                    s.word(k);
                    continue;
                }
                let (kind, a, b) = (*w.kind.get(k), *w.a.get(k), *w.b.get(k));
                s.word(u32::from(kind));
                match kind {
                    MEMBER_PORT => Self::port_ref(s, &self.rows.ports, a),
                    MEMBER_CELL_PIN | MEMBER_LOAD => {
                        Self::rowref(s, &self.rows.cells, &self.cell_rank, a);
                        s.word(b);
                    }
                    MEMBER_INST_PIN => {
                        Self::rowref(s, &self.rows.insts, &self.inst_rank, a);
                        self.callee_port(s, a, b);
                    }
                    MEMBER_DRIVE => self.lit(s, a << 1),
                    _ => {
                        s.word(a);
                        s.word(b);
                    }
                }
            }
        }
    }

    /// The port `port` of the callee of instance `inst`, as its place among the ports of the
    /// callee.
    fn callee_port(&self, s: &mut impl Sink, inst: u32, port: u32) {
        let ir = self.ir;
        if inst < ir.insts.callee.len() {
            let callee = BModuleId::new(*ir.insts.callee.get(inst));
            Self::port_ref(s, &ir.rows_of(callee).ports, port);
        } else {
            s.word(UNRESOLVED);
            s.word(port);
        }
    }
}

/// The words of a role: a code and its numbers.
fn role_words(s: &mut impl Sink, r: sc_db::Role) {
    use sc_db::Role;
    let (code, a, b) = match r {
        Role::A(i) => (0, i, 0),
        Role::B(i) => (1, i, 0),
        Role::Cin => (2, 0, 0),
        Role::Sum(i) => (3, i, 0),
        Role::Cout => (4, 0, 0),
        Role::FuseA(k, i) => (5, k, i),
        Role::FuseB(k, i) => (6, k, i),
        Role::Row(p, r) => (7, p, r),
        Role::RData(b) => (8, b, 0),
    };
    s.word(code);
    s.word(a);
    s.word(b);
}

/// The scope rows of each module, grouped in one pass over the scope table.
pub(crate) fn scope_index(ir: &BitIr) -> Vec<Vec<u32>> {
    let mut out = vec![Vec::new(); ir.modules.alive.len() as usize];
    let t = &ir.scope_rows;
    for i in 0..t.module.len() {
        if let Some(v) = out.get_mut(*t.module.get(i) as usize) {
            v.push(i);
        }
    }
    out
}

/// Every live module as a top: the walk of `by_depth` then reaches all of them.
struct AllModules<'a>(&'a BitIr);

impl HierSource for AllModules<'_> {
    type Module = BModuleId;

    fn tops(&self) -> Vec<BModuleId> {
        self.0.modules()
    }

    fn instances(&self, m: BModuleId) -> Vec<(&str, Option<BModuleId>)> {
        instances_of(self.0, m)
    }
}

fn instances_of(ir: &BitIr, m: BModuleId) -> Vec<(&str, Option<BModuleId>)> {
    ir.insts_of(m)
        .into_iter()
        .map(|i| (ir.str(ir.inst_name(i)), Some(ir.inst_callee(i))))
        .collect()
}

pub(crate) fn all_modules(ir: &BitIr) -> impl HierSource<Module = BModuleId> + '_ {
    AllModules(ir)
}

/// The modules that no live instance instantiates, as tops of the occurrence counts.
pub(crate) struct RealTops<'a>(pub(crate) &'a BitIr);

impl BitIr {
    /// The roots of the instance trees: the live modules that no live instance names, in ID
    /// order. The one rule of the roots: the occurrence counts of [`crate::merge::MergeReport`]
    /// and of the shared boundaries of `sc-synth` both read it.
    #[must_use]
    pub fn roots(&self) -> Vec<BModuleId> {
        RealTops(self).tops()
    }

    /// The live modules by height on the definition graph (`sc_db::occurrence::by_depth`): level
    /// 0 has the modules with no instance, and every module comes after all it instantiates.
    /// Each level is in ascending module order.
    #[must_use]
    pub fn modules_by_depth(&self) -> Vec<Vec<BModuleId>> {
        by_depth(&AllModules(self))
    }

    /// The occurrences of every live module below the roots ([`BitIr::roots`]), from the
    /// definition graph (`sc_db::occurrence::occurrence_counts`, no walk of the occurrences).
    #[must_use]
    pub fn occurrence_counts(&self) -> BTreeMap<BModuleId, u64> {
        sc_db::occurrence::occurrence_counts(&RealTops(self))
    }
}

impl HierSource for RealTops<'_> {
    type Module = BModuleId;

    fn tops(&self) -> Vec<BModuleId> {
        let ir = self.0;
        let mut used = vec![false; ir.modules.alive.len() as usize];
        for m in ir.modules() {
            for i in ir.insts_of(m) {
                used[ir.inst_callee(i).index()] = true;
            }
        }
        ir.modules()
            .into_iter()
            .filter(|m| !used[m.index()])
            .collect()
    }

    fn instances(&self, m: BModuleId) -> Vec<(&str, Option<BModuleId>)> {
        instances_of(self.0, m)
    }
}

/// The digest of chunk `c` of the live nodes.
fn chunk_digest(loc: &Local<'_>, c: usize) -> [u8; 32] {
    let mut d = Digest::new("sc.bit.body.nodes");
    loc.nodes(&mut d, c);
    d.finish()
}

fn tail_digest(loc: &Local<'_>, m: BModuleId) -> [u8; 32] {
    let mut d = Digest::new("sc.bit.body.tail");
    loc.tail(&mut d, m);
    d.finish()
}

fn combine(chunks: &[[u8; 32]], tail: &[u8; 32]) -> [u8; 32] {
    let mut d = Digest::new("sc.bit.body");
    d.u64(chunks.len() as u64);
    for c in chunks {
        d.bytes(c);
    }
    d.bytes(tail);
    d.finish()
}

/// The words of one module for the exact compare: the class, the callees in instance order,
/// the live nodes and the rest, each its own list, so no list can run into the next.
#[derive(PartialEq, Eq)]
pub(crate) struct Stream {
    class: u32,
    callees: Vec<u32>,
    nodes: Vec<u32>,
    tail: Vec<u32>,
}

impl BitIr {
    /// The body and content digest of every live module (see the module documentation). Bodies
    /// run through `par`, content bottom up one depth at a time; the result is the same at any
    /// thread count. `dp` is the region table the tags of the rows index.
    #[must_use]
    pub fn module_digests(&self, par: &impl Par, dp: &DpRegionTable) -> ModuleDigests {
        let n = self.modules.alive.len() as usize;
        let scopes = scope_index(self);
        let mods = self.modules();
        let live: Vec<usize> = par.map(mods.len(), |i| {
            let r = self.rows_of(mods[i]);
            r.nodes
                .iter()
                .filter(|&&k| *self.nodes.alive.get(k))
                .count()
        });
        let mut body = vec![[0u8; 32]; n];
        let small: Vec<usize> = (0..mods.len()).filter(|&i| live[i] <= NODE_CHUNK).collect();
        let digests = par.map(small.len(), |u| {
            let m = mods[small[u]];
            let loc = Local::new(self, m, &scopes[m.index()], dp);
            let chunks: Vec<[u8; 32]> = (0..loc.chunks()).map(|c| chunk_digest(&loc, c)).collect();
            combine(&chunks, &tail_digest(&loc, m))
        });
        for (u, d) in digests.into_iter().enumerate() {
            body[mods[small[u]].index()] = d;
        }
        // Large modules one at a time: the tables of one module, its chunks in parallel.
        for i in (0..mods.len()).filter(|&i| live[i] > NODE_CHUNK) {
            let m = mods[i];
            let loc = Local::new(self, m, &scopes[m.index()], dp);
            let nch = loc.chunks();
            let parts = par.map(nch + 1, |u| {
                if u < nch {
                    chunk_digest(&loc, u)
                } else {
                    tail_digest(&loc, m)
                }
            });
            body[m.index()] = combine(&parts[..nch], &parts[nch]);
        }
        let content = self.contents(&body, par);
        ModuleDigests { body, content }
    }

    /// The content digests from the body digests, bottom up one depth at a time.
    pub(crate) fn contents(&self, body: &[[u8; 32]], par: &impl Par) -> Vec<[u8; 32]> {
        let mut content = vec![[0u8; 32]; body.len()];
        for level in by_depth(&AllModules(self)) {
            let done: Vec<[u8; 32]> = par.map(level.len(), |k| {
                let m = level[k];
                let mut d = Digest::new("sc.bit.content");
                d.bytes(&body[m.index()]);
                let kids = self.insts_of(m);
                d.u32(u32::try_from(kids.len()).unwrap_or(NONE));
                for i in kids {
                    d.bytes(&content[self.inst_callee(i).index()]);
                }
                d.finish()
            });
            for (m, c) in level.iter().zip(done) {
                content[m.index()] = c;
            }
        }
        content
    }

    /// The stream of module `m` for the exact compare.
    pub(crate) fn stream(
        &self,
        scopes: &[Vec<u32>],
        dp: &DpRegionTable,
        class: u32,
        m: BModuleId,
    ) -> Stream {
        self.stream_seen(scopes, dp, class, m, &[])
    }

    /// [`BitIr::stream`] with each callee `c` replaced by `seen[c]` when that is a module (not
    /// `u32::MAX`): a callee that stays apart from an equal module is compared as that module.
    pub(crate) fn stream_seen(
        &self,
        scopes: &[Vec<u32>],
        dp: &DpRegionTable,
        class: u32,
        m: BModuleId,
        seen: &[u32],
    ) -> Stream {
        let loc = Local::new(self, m, &scopes[m.index()], dp);
        let mut nodes: Vec<u32> = Vec::new();
        for c in 0..loc.chunks() {
            loc.nodes(&mut nodes, c);
        }
        let mut tail: Vec<u32> = Vec::new();
        loc.tail(&mut tail, m);
        Stream {
            class,
            callees: self
                .insts_of(m)
                .into_iter()
                .map(|i| {
                    let c = self.inst_callee(i).raw();
                    seen.get(c as usize)
                        .copied()
                        .filter(|&s| s != u32::MAX)
                        .unwrap_or(c)
                })
                .collect(),
            nodes,
            tail,
        }
    }

    /// Whether modules `a` and `b` have the same body, by a direct compare of every field the
    /// body digest reads (see the module documentation), with the children compared by
    /// identity: the instances have the same callee modules, in order. It does not use the
    /// digests. It builds the stream of each module, so it costs the rows of the two modules
    /// and one pass over the scope table.
    #[must_use]
    pub fn same_body(&self, a: BModuleId, b: BModuleId, dp: &DpRegionTable) -> bool {
        let scopes = scope_index(self);
        self.stream(&scopes, dp, 0, a) == self.stream(&scopes, dp, 0, b)
    }
}

/// The modules of `modules` grouped by class and content digest, a group for each pair that
/// has two or more, ordered by the lowest module ID of the group, IDs ascending inside.
pub(crate) fn groups(
    modules: &[BModuleId],
    digest: &[[u8; 32]],
    class: &[u32],
) -> Vec<Vec<BModuleId>> {
    let mut by: BTreeMap<(u32, [u8; 32]), Vec<BModuleId>> = BTreeMap::new();
    for &m in modules {
        let c = class.get(m.index()).copied().unwrap_or(0);
        by.entry((c, digest[m.index()])).or_default().push(m);
    }
    let mut out: Vec<Vec<BModuleId>> = by.into_values().filter(|g| g.len() > 1).collect();
    out.sort_by_key(|g| g[0]);
    out
}
