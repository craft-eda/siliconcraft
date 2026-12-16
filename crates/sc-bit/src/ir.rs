//! The Bit IR model: tables, builder, queries and edits.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and ids read best as a, b, c, m, n"
)]

use std::collections::BTreeMap;
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_core::id::{DpRegionId, LibCellId};
use sc_core::scope::{ScopeRow, ScopeState, ScopeTree};
use sc_core::work::Probe;
use sc_db::Column;
use sc_db::Role;
use sc_db::error::{DB0001, DB0002};

use crate::codes::{
    BIT0001, BIT0002, BIT0003, BIT0004, BIT0005, BIT0006, BIT0008, BIT0101, BIT0104, BIT0106,
    BIT0107, BIT0111, BIT0112, BIT0114, BIT0115, BIT0116, BIT0122, BIT0125,
};
use crate::ids::{
    BInstId, BModuleId, BPortId, BStrId, CellId, MAX_NODES, NONE, NodeId, SeqId, TriId,
};
use crate::kind::{ASYNC_SETS, BitPortDir, CellKind, NodeKind, SEQ_KEEP, SYNC_SETS};
use crate::lit::Lit;
use crate::wires::{Wire, WireMember, WireTable, member_row};

mod body;
mod graft;
mod pin_cells;
mod units;
mod uses;
#[cfg(test)]
pub(crate) use body::IN_PLACE_PERMUTES;
pub use body::{
    Applied, ApplyFaults, Batch, BitBody, BodyBytes, Committed, Counts, FanMode, NewGate, NodeMap,
    Opened, PassView, Readers, State, View,
};
#[cfg(test)]
pub(crate) use body::{ApplyState, IdentKind, OpenFaults, OpenState};
pub use pin_cells::PinCell;
pub(crate) use pin_cells::PinCellMap;
pub use units::{ARITH_UNIT, COLUMNS, column_name};
pub use uses::{Hits, UseIndex};

/// Whether a control sets or resets its element.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum SetReset {
    /// The element takes 1 while the control is active.
    Set,
    /// The element takes 0 while the control is active.
    Reset,
}

/// The parameters of a `bit.dff`.
///
/// The polarity is the complement bit of each literal: a complemented clock is the falling
/// edge, and a complemented enable, set or reset is active low. The priority is the
/// asynchronous control, then the synchronous control, then the enable.
#[derive(Copy, Clone, Debug)]
pub struct DffSpec {
    /// The clock.
    pub clk: Lit,
    /// The data input.
    pub d: Lit,
    /// The enable, if any.
    pub en: Option<Lit>,
    /// The asynchronous set or reset, if any.
    pub async_ctrl: Option<(Lit, SetReset)>,
    /// The synchronous set or reset, if any.
    pub sync_ctrl: Option<(Lit, SetReset)>,
}

/// A sequential element as stored, with typed fields.
#[derive(Copy, Clone, Debug)]
pub struct SeqInfo {
    /// `Dff`, `Latch` or `ClockGate`.
    pub kind: NodeKind,
    /// The output node.
    pub node: NodeId,
    /// The clock of a flop or clock gate; none for a latch.
    pub clk: Option<Lit>,
    /// The enable: optional for a flop, the gate enable of a latch or clock gate.
    pub en: Option<Lit>,
    /// The data input, or the test enable of a clock gate.
    pub data: Lit,
    /// The asynchronous control of a flop.
    pub async_ctrl: Option<(Lit, SetReset)>,
    /// The synchronous control of a flop.
    pub sync_ctrl: Option<(Lit, SetReset)>,
    /// The RTL declares the element with `(* keep *)`.
    pub keep: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ModTable {
    pub alive: Column<bool>,
    pub name: Column<u32>,
    /// The number of scopes the origins of the module's rows index (at least 1; scope 0 is
    /// the module itself).
    pub scopes: Column<u32>,
}

/// The scope tree of the modules that have one: a row for each scope, the rows of a module in
/// scope order (parents first). A module without rows has the flat tree: every scope hangs
/// on scope 0.
#[derive(Clone, Debug, Default)]
pub(crate) struct ScopeTable {
    pub module: Column<u32>,
    /// The scope (not the row) of the parent in the same module, [`NONE`] for scope 0.
    pub parent: Column<u32>,
    /// The instance name of the scope in its parent, a string ID.
    pub name: Column<u32>,
    /// The name of the module the scope was an instance of, a string ID, or [`NONE`] when the
    /// builder of the tree did not say.
    pub inst_module: Column<u32>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct NodeTable {
    pub alive: Column<bool>,
    pub fanin: Column<[u32; 2]>,
    pub kind: Column<NodeKind>,
    pub module: Column<u32>,
    pub dp_region: Column<Option<DpRegionId>>,
    /// The scope the node comes from, below the `scopes` of its module.
    pub origin: Column<u32>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PortTable {
    pub bit: Column<u32>,
    pub dir: Column<BitPortDir>,
    pub driver: Column<u32>,
    pub module: Column<u32>,
    pub name: Column<u32>,
    /// 1 for a port of one bit that the RTL declares with a range (`logic [0:0] q`), else 0.
    pub vector: Column<u8>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct SeqTable {
    pub async_: Column<u32>,
    pub ctrl: Column<[u32; 2]>,
    pub data: Column<u32>,
    pub flags: Column<u8>,
    pub kind: Column<NodeKind>,
    pub name: Column<u32>,
    pub node: Column<u32>,
    pub sync: Column<u32>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CellTable {
    pub alive: Column<bool>,
    pub kind: Column<CellKind>,
    pub libcell: Column<u32>,
    pub module: Column<u32>,
    pub n_out: Column<u32>,
    pub name: Column<u32>,
    pub pins: Column<[u32; 2]>,
    pub dp_region: Column<Option<DpRegionId>>,
    /// The scope the cell comes from; its output nodes carry the same value.
    pub origin: Column<u32>,
    pub pin_lit: Column<u32>,
    /// The master pin index of each input then each output of every fixed cell, in cell
    /// order.
    pub master_pin: Column<u16>,
    /// Per cell: where its master pins start in `master_pin`, or `NONE` for a cell that is
    /// not fixed. Not stored: the loader and the builder derive it.
    pub master_start: Column<u32>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct InstTable {
    pub alive: Column<bool>,
    pub callee: Column<u32>,
    pub module: Column<u32>,
    pub name: Column<u32>,
    pub pins: Column<[u32; 2]>,
    pub pin_lit: Column<u32>,
    /// The scope the instance comes from; its output nodes carry the same value.
    pub origin: Column<u32>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct TriTable {
    pub alive: Column<bool>,
    pub cell: Column<u32>,
    pub data: Column<u32>,
    pub en: Column<u32>,
    pub module: Column<u32>,
}

/// The boundary literals of the arithmetic regions by (module, region).
pub(crate) type ArithMap = BTreeMap<(u32, u32), Vec<(Role, Lit)>>;

/// The rows of one module in each table, live and dead, in ID order. Not stored: the loader
/// derives them and the builders append to them, so a per-module query visits the rows of
/// its module only. A row never changes module and a kill only clears `alive`; the one edit that
/// removes or moves rows is the compaction of a module ([`BitIr::compact_module`]), which
/// rewrites the list of its module, so appends keep the lists right.
#[derive(Clone, Debug, Default)]
pub(crate) struct ModRows {
    pub(crate) nodes: Vec<u32>,
    pub(crate) ports: Vec<u32>,
    pub(crate) cells: Vec<u32>,
    pub(crate) insts: Vec<u32>,
    pub(crate) tris: Vec<u32>,
    pub(crate) wires: Vec<u32>,
    /// The first wire (a row of the wire table) that each cell (`0`) or instance (`1`) of the
    /// module is a member of, by kind and row: what a kill asks.
    wire_owners: std::collections::BTreeMap<(u8, u32), u32>,
}

/// The counters that the cost tests of the passes read: the work of a pass in rows, slots and
/// list entries, which does not depend on the load of the machine. They are off unless a test
/// turns them on ([`BitIr::set_probes`]) and count from any thread into the same counters.
#[derive(Clone, Debug, Default)]
pub struct Probes {
    /// The rows that the per-module queries and the wire lookups visited.
    pub rows: Probe,
    /// The slots that whole-design scans visited.
    pub slots: Probe,
    /// The list entries that the edits of a use index read.
    pub entries: Probe,
}

impl Probes {
    /// Counters that count, from zero.
    #[must_use]
    pub fn counting() -> Probes {
        Probes {
            rows: Probe::counting(),
            slots: Probe::counting(),
            entries: Probe::counting(),
        }
    }
}

/// The tables of the unread walk across the instance tree ([`BitIr::unread_nodes_across`]).
struct Hier {
    port_ord: Vec<u32>,
    outs: Vec<Vec<u32>>,
    by_callee: Vec<Vec<u32>>,
    top_outs: Vec<u32>,
}

/// A place that holds a literal.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Slot {
    Fanin(u32, usize),
    SeqCtrl(u32, usize),
    SeqData(u32),
    SeqAsync(u32),
    SeqSync(u32),
    CellPin(u32),
    InstPin(u32),
    PortDriver(u32),
    TriEn(u32),
    TriData(u32),
}

/// The number of rows of every table at one moment: a module added now has all its rows at
/// or after it. See [`BitIr::mark`] and [`BitIr::resolve_placeholders_since`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct BitMark {
    modules: u32,
    nodes: u32,
    seqs: u32,
    cells: u32,
    insts: u32,
    ports: u32,
    tris: u32,
    compactions: u32,
}

/// A row that defines output nodes and holds literals.
#[derive(Copy, Clone)]
enum Owner {
    Node(u32),
    Seq(u32),
    Cell(u32),
    Inst(u32),
}

fn same<T: Clone + PartialEq>(a: &Column<T>, b: &Column<T>) -> bool {
    a.len() == b.len() && a.iter().eq(b.iter())
}

fn bit0101(what: String) -> Diagnostic {
    Diagnostic::new(BIT0101, what)
}

/// A bit-level circuit: modules of AND and XOR nodes with complemented edges, sequential
/// elements, multi-output cell nodes, instances and ports.
///
/// Node 0 is the one constant-0 node and belongs to no module. A literal is
/// `node << 1 | complement` ([`Lit`]). IDs follow creation order, and a row is not reused until a compaction of its module
/// ([`BitIr::compact_module`], at the commit of a session) numbers the live rows in session
/// order and drops the dead ones.
/// The value is strictly 2-state. It is stored in a design as the extension
/// [`BIT`](crate::BIT).
#[derive(Clone, Debug)]
pub struct BitIr {
    pub(crate) modules: ModTable,
    pub(crate) nodes: NodeTable,
    pub(crate) ports: PortTable,
    pub(crate) seqs: SeqTable,
    pub(crate) cells: CellTable,
    pub(crate) insts: InstTable,
    pub(crate) tris: TriTable,
    pub(crate) wires: WireTable,
    pub(crate) strings: Column<Arc<str>>,
    pub(crate) scope_rows: ScopeTable,
    interner: Arc<BTreeMap<Arc<str>, u32>>,
    /// Per module: the number of input ports, of output ports (tri-state ports excluded), of
    /// tri-state ports, and of live instances of the module.
    mod_ports: Arc<Vec<[u32; 4]>>,
    /// Per module: its rows of every table ([`ModRows`]).
    rows: Arc<Vec<Arc<ModRows>>>,
    /// Per (module, name, is input): the last bit of that name, by the builder's rule that
    /// bits ascend.
    port_bits: Arc<BTreeMap<(u32, u32, bool), u32>>,
    /// The boundary literals of the arithmetic regions by (module, region), sorted by role.
    /// A role literal is a signal whose node is live; the node keeps its function when a pass
    /// moves its readers.
    pub(crate) arith: Arc<ArithMap>,
    /// The boundary pin cells of inlined scopes by the string of the cell name, see [`PinCell`].
    pub(crate) pin_cells: Arc<PinCellMap>,
    /// The work counters of the cost tests; off by default.
    probes: Probes,
    /// The number of compactions that changed this value: a [`BitMark`] of another count names
    /// rows that may have moved.
    compactions: u32,
    /// Lowers the node limit, so a test can reach it.
    #[cfg(test)]
    max_nodes: u32,
}

impl Default for BitIr {
    fn default() -> Self {
        BitIr::new()
    }
}

impl BitIr {
    /// An empty Bit IR: node 0, the constant, and nothing else.
    #[must_use]
    pub fn new() -> BitIr {
        let mut ir = BitIr::from_tables(
            ModTable::default(),
            NodeTable::default(),
            PortTable::default(),
            SeqTable::default(),
            CellTable::default(),
            InstTable::default(),
            TriTable::default(),
            WireTable::default(),
            Column::new(),
        );
        ir.nodes.alive.push(true);
        ir.nodes.fanin.push([0, 0]);
        ir.nodes.kind.push(NodeKind::Const0);
        ir.nodes.module.push(NONE);
        ir.nodes.dp_region.push(None);
        ir.nodes.origin.push(0);
        ir
    }

    /// Builds a value from loaded tables, which the loader has checked.
    #[allow(clippy::too_many_arguments, reason = "one argument per table")]
    pub(crate) fn from_tables(
        modules: ModTable,
        nodes: NodeTable,
        ports: PortTable,
        seqs: SeqTable,
        cells: CellTable,
        insts: InstTable,
        tris: TriTable,
        wires: WireTable,
        strings: Column<Arc<str>>,
    ) -> BitIr {
        let mut interner = BTreeMap::new();
        for (i, s) in strings.iter().enumerate() {
            interner
                .entry(Arc::clone(s))
                .or_insert_with(|| u32::try_from(i).unwrap_or(NONE));
        }
        BitIr::from_flat_tables(
            modules, nodes, ports, seqs, cells, insts, tris, wires, strings, interner,
        )
    }

    /// [`BitIr::from_tables`] with the interner of the strings made by the caller (the first
    /// row of each distinct string).
    #[allow(clippy::too_many_arguments, reason = "one argument per table")]
    pub(crate) fn from_flat_tables(
        modules: ModTable,
        nodes: NodeTable,
        ports: PortTable,
        seqs: SeqTable,
        cells: CellTable,
        insts: InstTable,
        tris: TriTable,
        wires: WireTable,
        strings: Column<Arc<str>>,
        interner: BTreeMap<Arc<str>, u32>,
    ) -> BitIr {
        let mut mod_ports = vec![[0u32; 4]; modules.alive.len() as usize];
        let mut rows = vec![ModRows::default(); modules.alive.len() as usize];
        let mut add = |m: u32, f: fn(&mut ModRows) -> &mut Vec<u32>, i: u32| {
            if let Some(r) = rows.get_mut(m as usize) {
                f(r).push(i);
            }
        };
        for i in 0..nodes.module.len() {
            add(*nodes.module.get(i), |r| &mut r.nodes, i);
        }
        for i in 0..ports.module.len() {
            add(*ports.module.get(i), |r| &mut r.ports, i);
        }
        for i in 0..cells.module.len() {
            add(*cells.module.get(i), |r| &mut r.cells, i);
        }
        for i in 0..insts.module.len() {
            add(*insts.module.get(i), |r| &mut r.insts, i);
        }
        for i in 0..tris.module.len() {
            add(*tris.module.get(i), |r| &mut r.tris, i);
        }
        for i in 0..wires.module.len() {
            add(*wires.module.get(i), |r| &mut r.wires, i);
        }
        let mut port_bits = BTreeMap::new();
        for i in 0..ports.dir.len() {
            let m = *ports.module.get(i);
            let dir = *ports.dir.get(i);
            // An inout port is no input, output or tri-state port of the module.
            let col = match dir {
                BitPortDir::In => Some(0),
                BitPortDir::Out => Some(1),
                BitPortDir::TriOut => Some(2),
                BitPortDir::Inout => None,
            };
            if let (Some(col), Some(c)) = (col, mod_ports.get_mut(m as usize)) {
                c[col] += 1;
            }
            if let Some(&name) = interner.get(&**strings.get(*ports.name.get(i))) {
                port_bits.insert((m, name, dir == BitPortDir::In), *ports.bit.get(i));
            }
        }
        for i in 0..insts.alive.len() {
            if let Some(c) = mod_ports.get_mut(*insts.callee.get(i) as usize)
                && *insts.alive.get(i)
            {
                c[3] += 1;
            }
        }
        BitIr {
            modules,
            nodes,
            ports,
            seqs,
            cells,
            insts,
            tris,
            wires,
            strings,
            scope_rows: ScopeTable::default(),
            interner: Arc::new(interner),
            mod_ports: Arc::new(mod_ports),
            rows: Arc::new(rows.into_iter().map(Arc::new).collect()),
            port_bits: Arc::new(port_bits),
            arith: Arc::new(BTreeMap::new()),
            pin_cells: Arc::new(BTreeMap::new()),
            probes: Probes::default(),
            compactions: 0,
            #[cfg(test)]
            max_nodes: MAX_NODES,
        }
    }

    /// Turns the work counters on (or off, with `Probes::default()`): a test reads them after a
    /// pass, which may run on other threads. Clones of this value count into the same counters.
    pub fn set_probes(&mut self, probes: Probes) {
        self.probes = probes;
    }

    /// The work counters of this value.
    #[must_use]
    pub fn probes(&self) -> &Probes {
        &self.probes
    }

    /// Counts `n` rows that a pass outside this crate looked at to answer one query (a scan of
    /// a list for one member). A counter that is off costs one branch.
    #[inline]
    pub fn note_visits(&self, n: u64) {
        self.probes.rows.add(n);
    }

    #[cfg(test)]
    pub(crate) fn set_max_nodes_for_test(&mut self, n: u32) {
        self.max_nodes = n;
    }

    /// The row lists of module `m`, copied for this value first when a clone shares them.
    fn rows_mut(&mut self, m: usize) -> Option<&mut ModRows> {
        if m >= self.rows.len() {
            return None;
        }
        Some(Arc::make_mut(&mut Arc::make_mut(&mut self.rows)[m]))
    }

    /// The port and instance counters of module `m`, copied for this value first when a clone
    /// shares them.
    fn ports_mut(&mut self, m: usize) -> Option<&mut [u32; 4]> {
        if m >= self.mod_ports.len() {
            return None;
        }
        Arc::make_mut(&mut self.mod_ports).get_mut(m)
    }

    fn intern(&mut self, s: &str) -> u32 {
        if let Some(&id) = self.interner.get(s) {
            return id;
        }
        let id = self.strings.len();
        let a: Arc<str> = Arc::from(s);
        self.strings.push(Arc::clone(&a));
        Arc::make_mut(&mut self.interner).insert(a, id);
        id
    }

    // ---- checks ----

    fn check_module(&self, m: BModuleId) -> Result<(), Diagnostic> {
        if m.raw() >= self.modules.alive.len() {
            Err(Diagnostic::new(DB0002, format!("{m} is out of range")))
        } else if !*self.modules.alive.get(m.raw()) {
            Err(Diagnostic::new(DB0001, format!("{m} is deleted")))
        } else {
            Ok(())
        }
    }

    /// `l` must name a live node of module `m`, or node 0.
    fn check_lit(&self, m: BModuleId, l: Lit) -> Result<(), Diagnostic> {
        let n = l.node().raw();
        if n >= self.nodes.alive.len() {
            return Err(bit0101(format!(
                "literal {} names {}, which does not exist",
                l.raw(),
                l.node()
            )));
        }
        if !*self.nodes.alive.get(n) {
            return Err(bit0101(format!(
                "literal {} names {}, which is dead",
                l.raw(),
                l.node()
            )));
        }
        if n != 0 && *self.nodes.module.get(n) != m.raw() {
            return Err(bit0101(format!(
                "literal {} names {}, which is in another module than {m}",
                l.raw(),
                l.node()
            )));
        }
        Ok(())
    }

    fn check_lits(&self, m: BModuleId, lits: &[Lit]) -> Result<(), Diagnostic> {
        lits.iter().try_for_each(|&l| self.check_lit(m, l))
    }

    /// The bits of one port name go up: `bit` must be above the last bit of `name` in `m`
    /// (outputs and tri-state outputs share a class, inputs are another).
    fn check_port_bit(
        &self,
        m: BModuleId,
        name: &str,
        bit: u32,
        dir: BitPortDir,
    ) -> Result<(), Diagnostic> {
        let Some(&id) = self.interner.get(name) else {
            return Ok(());
        };
        match self.port_bits.get(&(m.raw(), id, dir == BitPortDir::In)) {
            Some(&last) if bit <= last => Err(Diagnostic::new(
                BIT0104,
                format!("bit {bit} of `{name}` in {m} is not above the last bit {last}"),
            )),
            _ => Ok(()),
        }
    }

    /// A module with a live instance takes no new input or output port.
    fn check_not_instantiated(&self, m: BModuleId) -> Result<(), Diagnostic> {
        if self.mod_ports[m.index()][3] > 0 {
            return Err(Diagnostic::new(
                BIT0107,
                format!("{m} has a live instance, so its ports cannot change"),
            ));
        }
        Ok(())
    }

    /// The most nodes the IR holds ([`MAX_NODES`]; a test can lower it).
    #[allow(clippy::unused_self, reason = "a test lowers the limit of one value")]
    fn node_limit(&self) -> u32 {
        #[cfg(test)]
        return self.max_nodes;
        #[cfg(not(test))]
        return MAX_NODES;
    }

    /// Room for `n` more nodes.
    fn room(&self, n: u32) -> Result<(), Diagnostic> {
        let limit = self.node_limit();
        match self.nodes.alive.len().checked_add(n) {
            Some(total) if total <= limit => Ok(()),
            _ => Err(Diagnostic::new(
                BIT0002,
                format!("a Bit IR holds at most {limit} nodes"),
            )),
        }
    }

    fn push_node(
        &mut self,
        module: u32,
        kind: NodeKind,
        fanin: [u32; 2],
        dp: Option<DpRegionId>,
    ) -> NodeId {
        let id = self.nodes.alive.push(true);
        self.nodes.fanin.push(fanin);
        self.nodes.kind.push(kind);
        self.nodes.module.push(module);
        self.nodes.dp_region.push(dp);
        self.nodes.origin.push(0);
        if let Some(r) = self.rows_mut(module as usize) {
            r.nodes.push(id);
        }
        NodeId::new(id)
    }

    fn push_port(
        &mut self,
        m: BModuleId,
        name: &str,
        bit: u32,
        dir: BitPortDir,
        driver: u32,
    ) -> BPortId {
        let name = self.intern(name);
        let id = self.ports.bit.push(bit);
        self.ports.dir.push(dir);
        self.ports.driver.push(driver);
        self.ports.vector.push(0);
        self.ports.module.push(m.raw());
        self.ports.name.push(name);
        if let Some(r) = self.rows_mut(m.index()) {
            r.ports.push(id);
        }
        let col = match dir {
            BitPortDir::In => Some(0),
            BitPortDir::Out => Some(1),
            BitPortDir::TriOut => Some(2),
            BitPortDir::Inout => None,
        };
        if let Some(col) = col {
            Arc::make_mut(&mut self.mod_ports)[m.index()][col] += 1;
        }
        Arc::make_mut(&mut self.port_bits).insert((m.raw(), name, dir == BitPortDir::In), bit);
        BPortId::new(id)
    }

    // ---- builder ----

    /// Adds a module.
    pub fn add_module(&mut self, name: &str) -> BModuleId {
        let name = self.intern(name);
        let id = self.modules.alive.push(true);
        self.modules.name.push(name);
        self.modules.scopes.push(1);
        Arc::make_mut(&mut self.mod_ports).push([0; 4]);
        Arc::make_mut(&mut self.rows).push(Arc::default());
        BModuleId::new(id)
    }

    /// Adds an input port bit and its node, and returns the node's literal.
    ///
    /// # Errors
    /// `DB0001` or `DB0002` for a dead or missing module, `BIT0107` when the module has a live
    /// instance, `BIT0104` when `bit` is not above the last bit of `name`, `BIT0002` at the
    /// node limit.
    pub fn add_input(&mut self, m: BModuleId, name: &str, bit: u32) -> Result<Lit, Diagnostic> {
        self.check_module(m)?;
        self.check_not_instantiated(m)?;
        self.check_port_bit(m, name, bit, BitPortDir::In)?;
        self.room(1)?;
        let port = self.ports.bit.len();
        let node = self.push_node(m.raw(), NodeKind::Input, [port, 0], None);
        let lit = Lit::new(node, false);
        self.push_port(m, name, bit, BitPortDir::In, lit.raw());
        Ok(lit)
    }

    /// The port bit made last, or `None` before the first.
    #[must_use]
    pub fn last_port(&self) -> Option<BPortId> {
        let n = self.ports.bit.len();
        (n > 0).then(|| BPortId::new(n - 1))
    }

    /// Marks the port bit `p` as declared with a range (`logic [0:0] q`), so a netlist writes
    /// it as `q[0]`. The mark is for a port of one bit: bit 0 of a name with no other bit.
    ///
    /// # Errors
    /// `DB0001` or `DB0002` for a dead or missing module, `BIT0104` when the port has another
    /// bit than bit 0 or the name has more than one bit.
    pub fn set_port_vector(&mut self, p: BPortId) -> Result<(), Diagnostic> {
        let m = BModuleId::new(*self.ports.module.get(p.raw()));
        self.check_module(m)?;
        let info = self.port_info(p);
        let name = info.name;
        let bits = self
            .ports_of(m)
            .into_iter()
            .chain(self.inouts_of(m))
            .filter(|q| *self.ports.name.get(q.raw()) == name.raw())
            .count();
        if info.bit != 0 || bits != 1 {
            return Err(Diagnostic::new(
                BIT0104,
                format!(
                    "port {}[{}] is not a port of one bit: the vector mark is for bit 0 of a \
                     name with no other bit",
                    self.str(name),
                    info.bit
                ),
            ));
        }
        self.ports.vector.set(p.raw(), 1);
        Ok(())
    }

    /// Adds an output port bit driven by `driver`.
    ///
    /// # Errors
    /// `DB0001` or `DB0002` for a dead or missing module, `BIT0107` when the module has a live
    /// instance, `BIT0104` when `bit` is not above the last bit of `name`, `BIT0101` for a
    /// driver that is not valid.
    pub fn add_output(
        &mut self,
        m: BModuleId,
        name: &str,
        bit: u32,
        driver: Lit,
    ) -> Result<BPortId, Diagnostic> {
        self.check_module(m)?;
        self.check_not_instantiated(m)?;
        self.check_port_bit(m, name, bit, BitPortDir::Out)?;
        self.check_lit(m, driver)?;
        Ok(self.push_port(m, name, bit, BitPortDir::Out, driver.raw()))
    }

    /// Adds a tri-state output port bit: the port node that binds the enable `en`, the data
    /// `data` and the library cell `cell` that drives the port. Optimisation does not look
    /// inside it.
    ///
    /// # Errors
    /// `DB0001` or `DB0002` for a dead or missing module, `BIT0112` when the module has a live
    /// instance, `BIT0104` when `bit` is not above the last bit of `name`, `BIT0101` for an
    /// enable or data literal that is not valid.
    pub fn add_tri_output(
        &mut self,
        m: BModuleId,
        name: &str,
        bit: u32,
        en: Lit,
        data: Lit,
        cell: LibCellId,
    ) -> Result<TriId, Diagnostic> {
        self.check_module(m)?;
        if self.mod_ports[m.index()][3] > 0 {
            return Err(Diagnostic::new(
                BIT0112,
                format!("{m} has a live instance and cannot get a tri-state port"),
            ));
        }
        self.check_port_bit(m, name, bit, BitPortDir::TriOut)?;
        self.check_lits(m, &[en, data])?;
        Ok(self.raw_tri_output(m, name, bit, en, data, cell))
    }

    /// Adds `a & b`. The fanins are stored in literal order. There is no hashing and no
    /// simplification: the same AND twice is two nodes.
    ///
    /// # Errors
    /// `DB0001` or `DB0002` for a dead or missing module, `BIT0101` for a fanin that is not
    /// valid, `BIT0002` at the node limit.
    pub fn and(
        &mut self,
        m: BModuleId,
        a: Lit,
        b: Lit,
        dp_region: Option<DpRegionId>,
    ) -> Result<Lit, Diagnostic> {
        self.check_module(m)?;
        self.check_lits(m, &[a, b])?;
        self.room(1)?;
        let (x, y) = if a <= b { (a, b) } else { (b, a) };
        let n = self.push_node(m.raw(), NodeKind::And, [x.raw(), y.raw()], dp_region);
        Ok(Lit::new(n, false))
    }

    /// Adds `a ^ b`. The node stores the fanins uncomplemented, in literal order, and the
    /// returned literal is complemented for an odd number of complements.
    ///
    /// # Errors
    /// As [`BitIr::and`].
    pub fn xor(
        &mut self,
        m: BModuleId,
        a: Lit,
        b: Lit,
        dp_region: Option<DpRegionId>,
    ) -> Result<Lit, Diagnostic> {
        self.check_module(m)?;
        self.check_lits(m, &[a, b])?;
        self.room(1)?;
        let flip = a.is_compl() != b.is_compl();
        let (pa, pb) = (Lit::new(a.node(), false), Lit::new(b.node(), false));
        let (x, y) = if pa <= pb { (pa, pb) } else { (pb, pa) };
        let n = self.push_node(m.raw(), NodeKind::Xor, [x.raw(), y.raw()], dp_region);
        Ok(Lit::new(n, flip))
    }

    #[allow(clippy::too_many_arguments, reason = "one argument per stored column")]
    fn push_seq(
        &mut self,
        m: BModuleId,
        kind: NodeKind,
        ctrl: [u32; 2],
        data: u32,
        async_: u32,
        sync: u32,
        flags: u8,
        name: &str,
        dp: Option<DpRegionId>,
    ) -> (SeqId, Lit) {
        let name = self.intern(name);
        let seq = self.seqs.node.len();
        let node = self.push_node(m.raw(), kind, [seq, 0], dp);
        self.seqs.async_.push(async_);
        self.seqs.ctrl.push(ctrl);
        self.seqs.data.push(data);
        self.seqs.flags.push(flags);
        self.seqs.kind.push(kind);
        self.seqs.name.push(name);
        self.seqs.node.push(node.raw());
        self.seqs.sync.push(sync);
        (SeqId::new(seq), Lit::new(node, false))
    }

    /// Adds a `bit.dff` called `name` and returns it with its output literal. For feedback,
    /// give a placeholder `d` and close the loop with [`BitIr::set_seq_data`]. The name of an
    /// element is unique in its module; the verifier checks that (`BIT0403`).
    ///
    /// # Errors
    /// `DB0001` or `DB0002` for a dead or missing module, `BIT0101` for a literal that is not
    /// valid, `BIT0002` at the node limit.
    pub fn dff(
        &mut self,
        m: BModuleId,
        spec: DffSpec,
        name: &str,
        dp_region: Option<DpRegionId>,
    ) -> Result<(SeqId, Lit), Diagnostic> {
        self.check_module(m)?;
        self.check_lits(m, &[spec.clk, spec.d])?;
        for l in [spec.en]
            .into_iter()
            .chain([spec.async_ctrl, spec.sync_ctrl].map(|c| c.map(|c| c.0)))
            .flatten()
        {
            self.check_lit(m, l)?;
        }
        self.room(1)?;
        let raw = |c: Option<(Lit, SetReset)>| c.map_or(NONE, |c| c.0.raw());
        let mut flags = 0;
        if matches!(spec.async_ctrl, Some((_, SetReset::Set))) {
            flags |= ASYNC_SETS;
        }
        if matches!(spec.sync_ctrl, Some((_, SetReset::Set))) {
            flags |= SYNC_SETS;
        }
        Ok(self.push_seq(
            m,
            NodeKind::Dff,
            [spec.clk.raw(), spec.en.map_or(NONE, Lit::raw)],
            spec.d.raw(),
            raw(spec.async_ctrl),
            raw(spec.sync_ctrl),
            flags,
            name,
            dp_region,
        ))
    }

    /// Adds a `bit.latch` called `name`, transparent while `en` is active.
    ///
    /// # Errors
    /// As [`BitIr::dff`].
    pub fn latch(
        &mut self,
        m: BModuleId,
        en: Lit,
        d: Lit,
        name: &str,
        dp_region: Option<DpRegionId>,
    ) -> Result<(SeqId, Lit), Diagnostic> {
        self.check_module(m)?;
        self.check_lits(m, &[en, d])?;
        self.room(1)?;
        Ok(self.push_seq(
            m,
            NodeKind::Latch,
            [en.raw(), NONE],
            d.raw(),
            NONE,
            NONE,
            0,
            name,
            dp_region,
        ))
    }

    /// Adds a `bit.clock_gate` called `name`: `clk` gated by `en` or the test enable `te`.
    ///
    /// # Errors
    /// As [`BitIr::dff`].
    pub fn clock_gate(
        &mut self,
        m: BModuleId,
        clk: Lit,
        en: Lit,
        te: Lit,
        name: &str,
        dp_region: Option<DpRegionId>,
    ) -> Result<(SeqId, Lit), Diagnostic> {
        self.check_module(m)?;
        self.check_lits(m, &[clk, en, te])?;
        self.room(1)?;
        Ok(self.push_seq(
            m,
            NodeKind::ClockGate,
            [clk.raw(), en.raw()],
            te.raw(),
            NONE,
            NONE,
            0,
            name,
            dp_region,
        ))
    }

    /// Sets the data input of a sequential element (the test enable of a clock gate).
    ///
    /// # Errors
    /// `DB0002` for a missing element, `DB0001` for a dead one, `BIT0101` for a literal that
    /// is not valid in its module.
    pub fn set_seq_data(&mut self, seq: SeqId, d: Lit) -> Result<(), Diagnostic> {
        if seq.raw() >= self.seqs.node.len() {
            return Err(Diagnostic::new(DB0002, format!("{seq} is out of range")));
        }
        let node = *self.seqs.node.get(seq.raw());
        if !self.is_alive(NodeId::new(node)) {
            return Err(Diagnostic::new(DB0001, format!("{seq} is deleted")));
        }
        let m = BModuleId::new(*self.nodes.module.get(node));
        self.check_lit(m, d)?;
        self.seqs.data.set(seq.raw(), d.raw());
        Ok(())
    }

    /// Sets the clock and the enable of each flop of `edits` (`(element, clk, en)`), all or
    /// nothing: every edit is checked before the first write. The data input and both
    /// controls of the flop stay. This is not an indexed edit: a `UseIndex` built before it
    /// is stale.
    ///
    /// # Errors
    /// `DB0002` for an element out of range, `DB0001` for a deleted one, `BIT0122` for an
    /// element that is not a `dff`, `BIT0101` for a literal that is not valid in the module of
    /// the element.
    pub fn set_dff_controls(
        &mut self,
        edits: &[(SeqId, Lit, Option<Lit>)],
    ) -> Result<(), Diagnostic> {
        for &(seq, clk, en) in edits {
            if seq.raw() >= self.seqs.node.len() {
                return Err(Diagnostic::new(DB0002, format!("{seq} is out of range")));
            }
            let node = *self.seqs.node.get(seq.raw());
            if !self.is_alive(NodeId::new(node)) {
                return Err(Diagnostic::new(DB0001, format!("{seq} is deleted")));
            }
            let kind = *self.seqs.kind.get(seq.raw());
            if kind != NodeKind::Dff {
                let what = if kind == NodeKind::Latch {
                    "latch"
                } else {
                    "clock gate"
                };
                return Err(Diagnostic::new(
                    BIT0122,
                    format!("{seq} is a {what}, not a flop"),
                ));
            }
            let m = BModuleId::new(*self.nodes.module.get(node));
            self.check_lit(m, clk)?;
            if let Some(en) = en {
                self.check_lit(m, en)?;
            }
        }
        for &(seq, clk, en) in edits {
            self.seqs
                .ctrl
                .set(seq.raw(), [clk.raw(), en.map_or(NONE, Lit::raw)]);
        }
        Ok(())
    }

    /// The number of sequential element rows, live or dead. Element `i` is `SeqId::new(i)`.
    #[must_use]
    pub fn seq_count(&self) -> u32 {
        self.seqs.node.len()
    }

    /// The module and the node of element `seq` when its node is live, else `None`.
    ///
    /// # Panics
    /// Panics when `seq` is not below [`BitIr::seq_count`].
    #[must_use]
    pub fn seq_live(&self, seq: SeqId) -> Option<(BModuleId, NodeId)> {
        let node = *self.seqs.node.get(seq.raw());
        if !self.is_alive(NodeId::new(node)) {
            return None;
        }
        Some((
            BModuleId::new(*self.nodes.module.get(node)),
            NodeId::new(node),
        ))
    }

    /// Sets the synchronous control of each flop of `edits` (`(element, control)`; `None`
    /// clears it), all or nothing: every edit is checked before the first write. The data
    /// input, the clock, the enable and the asynchronous control of the flop stay. This is not
    /// an indexed edit: a `UseIndex` built before it is stale.
    ///
    /// # Errors
    /// `DB0002` for an element out of range, `DB0001` for a deleted one, `BIT0122` for an
    /// element that is not a `dff`, `BIT0101` for a literal that is not valid in the module of
    /// the element.
    pub fn set_dff_sync(
        &mut self,
        edits: &[(SeqId, Option<(Lit, SetReset)>)],
    ) -> Result<(), Diagnostic> {
        for &(seq, ctrl) in edits {
            if seq.raw() >= self.seqs.node.len() {
                return Err(Diagnostic::new(DB0002, format!("{seq} is out of range")));
            }
            let node = *self.seqs.node.get(seq.raw());
            if !self.is_alive(NodeId::new(node)) {
                return Err(Diagnostic::new(DB0001, format!("{seq} is deleted")));
            }
            let kind = *self.seqs.kind.get(seq.raw());
            if kind != NodeKind::Dff {
                let what = if kind == NodeKind::Latch {
                    "latch"
                } else {
                    "clock gate"
                };
                return Err(Diagnostic::new(
                    BIT0122,
                    format!("{seq} is a {what}, not a flop"),
                ));
            }
            if let Some((l, _)) = ctrl {
                self.check_lit(BModuleId::new(*self.nodes.module.get(node)), l)?;
            }
        }
        for &(seq, ctrl) in edits {
            let mut flags = *self.seqs.flags.get(seq.raw()) & !SYNC_SETS;
            let raw = if let Some((l, kind)) = ctrl {
                if kind == SetReset::Set {
                    flags |= SYNC_SETS;
                }
                l.raw()
            } else {
                NONE
            };
            self.seqs.sync.set(seq.raw(), raw);
            self.seqs.flags.set(seq.raw(), flags);
        }
        Ok(())
    }

    /// Adds a multi-output cell node bound to the library cell `cell`. The inputs are in pin
    /// order; the outputs are new `cell_out` nodes with consecutive IDs, in pin order.
    ///
    /// # Errors
    /// `BIT0106` when `kind` is `Fixed` (use [`BitIr::fixed_cell`]) or the input count is not
    /// the one of `kind`, `DB0001` or `DB0002` for a dead or missing module, `BIT0101` for an
    /// input that is not valid, `BIT0002` at the node limit.
    pub fn cell(
        &mut self,
        m: BModuleId,
        kind: CellKind,
        cell: LibCellId,
        inputs: &[Lit],
        dp_region: Option<DpRegionId>,
    ) -> Result<(CellId, Vec<Lit>), Diagnostic> {
        self.check_module(m)?;
        let (Some(n_in), Some(n_out)) = (kind.input_count(), kind.output_count()) else {
            return Err(Diagnostic::new(
                BIT0106,
                format!("a {kind:?} cell takes its pins from `fixed_cell`"),
            ));
        };
        if inputs.len() != n_in as usize {
            return Err(Diagnostic::new(
                BIT0106,
                format!(
                    "a {kind:?} cell has {n_in} input pins, but {} were given",
                    inputs.len()
                ),
            ));
        }
        self.check_lits(m, inputs)?;
        self.room(n_out)?;
        let name = self.intern("");
        Ok(self.push_cell(m, kind, cell, name, inputs, n_in, n_out, dp_region))
    }

    /// Adds a library cell that the RTL instantiates, kept as it is. `inputs` pairs the pin
    /// index in the master with the literal on that pin, in the order of the instance;
    /// `outputs` lists the master pin of each output. The outputs are new `cell_out` nodes
    /// with consecutive IDs, in that order. The name of a fixed cell is its instance name.
    ///
    /// # Errors
    /// `DB0001` or `DB0002` for a dead or missing module, `BIT0101` for an input that is not
    /// valid, `BIT0002` at the node limit.
    pub fn fixed_cell(
        &mut self,
        m: BModuleId,
        cell: LibCellId,
        name: &str,
        inputs: &[(u16, Lit)],
        outputs: &[u16],
        dp_region: Option<DpRegionId>,
    ) -> Result<(CellId, Vec<Lit>), Diagnostic> {
        self.check_module(m)?;
        let lits: Vec<Lit> = inputs.iter().map(|p| p.1).collect();
        self.check_lits(m, &lits)?;
        let too_many = || Diagnostic::new(BIT0002, "a cell has more pins than a Bit IR holds");
        u32::try_from(inputs.len()).map_err(|_| too_many())?;
        let n_out = u32::try_from(outputs.len()).map_err(|_| too_many())?;
        self.room(n_out)?;
        Ok(self.raw_fixed_cell(m, cell, name, inputs, outputs, dp_region))
    }

    #[allow(clippy::too_many_arguments, reason = "one argument per stored column")]
    fn push_cell(
        &mut self,
        m: BModuleId,
        kind: CellKind,
        cell: LibCellId,
        name: u32,
        inputs: &[Lit],
        n_in: u32,
        n_out: u32,
        dp_region: Option<DpRegionId>,
    ) -> (CellId, Vec<Lit>) {
        let start = self.cells.pin_lit.len();
        for l in inputs {
            self.cells.pin_lit.push(l.raw());
        }
        let id = self.cells.alive.push(true);
        self.cells.kind.push(kind);
        self.cells.libcell.push(cell.raw());
        self.cells.module.push(m.raw());
        if let Some(r) = self.rows_mut(m.index()) {
            r.cells.push(id);
        }
        self.cells.n_out.push(n_out);
        self.cells.name.push(name);
        self.cells.pins.push([start, n_in]);
        self.cells.dp_region.push(dp_region);
        self.cells.origin.push(0);
        self.cells.master_start.push(NONE);
        let outs = (0..n_out)
            .map(|pin| {
                let n = self.push_node(m.raw(), NodeKind::CellOut, [id, pin], dp_region);
                Lit::new(n, false)
            })
            .collect();
        (CellId::new(id), outs)
    }

    /// Adds an instance of `callee` in `m`. The inputs are in the port order of the callee's
    /// input ports; the outputs are new `inst_out` nodes, one per output port of the callee
    /// (tri-state ports are not instance outputs).
    ///
    /// # Errors
    /// `BIT0107` when `callee` is missing or dead, or the input count differs from the
    /// callee's input ports; `BIT0111` when `callee` is `m` itself; `BIT0112` when `callee`
    /// has a tri-state port; `DB0001` or `DB0002` for a dead or missing `m`, `BIT0101` for an
    /// input that is not valid, `BIT0002` at the node limit.
    pub fn inst(
        &mut self,
        m: BModuleId,
        callee: BModuleId,
        name: &str,
        inputs: &[Lit],
    ) -> Result<(BInstId, Vec<Lit>), Diagnostic> {
        self.check_module(m)?;
        if callee == m {
            return Err(Diagnostic::new(
                BIT0111,
                format!("{m} cannot instantiate itself"),
            ));
        }
        if callee.raw() >= self.modules.alive.len() || !*self.modules.alive.get(callee.raw()) {
            return Err(Diagnostic::new(
                BIT0107,
                format!("{callee} is not a live module"),
            ));
        }
        let [n_in, n_out, n_tri, _] = self.mod_ports[callee.index()];
        if n_tri > 0 {
            return Err(Diagnostic::new(
                BIT0112,
                format!("{callee} has a tri-state port and cannot be instantiated"),
            ));
        }
        if inputs.len() != n_in as usize {
            return Err(Diagnostic::new(
                BIT0107,
                format!(
                    "{callee} has {n_in} input ports, but the instance has {} inputs",
                    inputs.len()
                ),
            ));
        }
        self.check_lits(m, inputs)?;
        self.room(n_out)?;
        Ok(self.raw_inst(m, callee, name, inputs, n_out))
    }

    // ---- unchecked builders ----
    //
    // The text reader builds rows in the order of the text, where a literal may name a node
    // that does not exist yet, and leaves every rule to the verifier. These builders check
    // nothing and never panic; they do keep the counters that the builder rules read.

    /// Adds an input port bit and its node without any check.
    pub(crate) fn raw_input(
        &mut self,
        m: BModuleId,
        name: &str,
        bit: u32,
        vector: bool,
        dp_region: Option<DpRegionId>,
    ) -> NodeId {
        let port = self.ports.bit.len();
        let node = self.push_node(m.raw(), NodeKind::Input, [port, 0], dp_region);
        self.push_port(m, name, bit, BitPortDir::In, node.raw() << 1);
        self.mark_last_port(vector);
        node
    }

    /// Gives the port row just pushed the vector mark.
    fn mark_last_port(&mut self, vector: bool) {
        if vector {
            self.ports.vector.set(self.ports.vector.len() - 1, 1);
        }
    }

    /// Adds an output port bit driven by the raw literal `driver`.
    pub(crate) fn raw_output(
        &mut self,
        m: BModuleId,
        name: &str,
        bit: u32,
        vector: bool,
        driver: u32,
    ) {
        self.push_port(m, name, bit, BitPortDir::Out, driver);
        self.mark_last_port(vector);
    }

    /// Adds an `inout` port bit without any check.
    pub(crate) fn raw_inout(&mut self, m: BModuleId, name: &str, bit: u32, vector: bool) {
        self.push_port(m, name, bit, BitPortDir::Inout, NONE);
        self.mark_last_port(vector);
    }

    /// Adds a wire without any check; the members are rows as stored.
    pub(crate) fn raw_wire(&mut self, m: BModuleId, name: &str, members: &[WireMember]) {
        let name = self.intern(name);
        let start = self.wires.kind.len();
        for mem in members {
            let (kind, a, b) = member_row(*mem);
            self.wires.kind.push(kind);
            self.wires.a.push(a);
            self.wires.b.push(b);
        }
        let count = u32::try_from(members.len()).unwrap_or(u32::MAX);
        let row = self.wires.module.push(m.raw());
        self.wires.name.push(name);
        self.wires.members.push([start, count]);
        let owners = self.wire_owner_keys(row);
        if let Some(r) = self.rows_mut(m.index()) {
            r.wires.push(row);
            for k in owners {
                r.wire_owners.entry(k).or_insert(row);
            }
        }
    }

    /// Adds a tri-state output port bit.
    pub(crate) fn raw_tri_output(
        &mut self,
        m: BModuleId,
        name: &str,
        bit: u32,
        en: Lit,
        data: Lit,
        cell: LibCellId,
    ) -> TriId {
        let id = self.tris.alive.push(true);
        self.tris.cell.push(cell.raw());
        self.tris.data.push(data.raw());
        self.tris.en.push(en.raw());
        self.tris.module.push(m.raw());
        if let Some(r) = self.rows_mut(m.index()) {
            r.tris.push(id);
        }
        self.push_port(m, name, bit, BitPortDir::TriOut, id);
        TriId::new(id)
    }

    /// Adds an `and` or `xor` node with the given raw operands, as they are.
    pub(crate) fn raw_gate(
        &mut self,
        m: BModuleId,
        kind: NodeKind,
        fanin: [u32; 2],
        dp_region: Option<DpRegionId>,
    ) -> NodeId {
        self.push_node(m.raw(), kind, fanin, dp_region)
    }

    /// Adds a sequential element and its node. The controls are raw literals, `NONE` for none.
    #[allow(clippy::too_many_arguments, reason = "one argument per stored column")]
    pub(crate) fn raw_seq(
        &mut self,
        m: BModuleId,
        kind: NodeKind,
        ctrl: [u32; 2],
        data: u32,
        async_: u32,
        sync: u32,
        flags: u8,
        name: &str,
        dp_region: Option<DpRegionId>,
    ) -> NodeId {
        self.push_seq(m, kind, ctrl, data, async_, sync, flags, name, dp_region)
            .1
            .node()
    }

    /// Adds a cell that is not fixed with `n_out` output nodes.
    pub(crate) fn raw_cell(
        &mut self,
        m: BModuleId,
        kind: CellKind,
        cell: LibCellId,
        inputs: &[Lit],
        n_out: u32,
        dp_region: Option<DpRegionId>,
    ) -> CellId {
        let name = self.intern("");
        let n_in = u32::try_from(inputs.len()).unwrap_or(u32::MAX);
        self.push_cell(m, kind, cell, name, inputs, n_in, n_out, dp_region)
            .0
    }

    /// Adds a fixed cell.
    pub(crate) fn raw_fixed_cell(
        &mut self,
        m: BModuleId,
        cell: LibCellId,
        name: &str,
        inputs: &[(u16, Lit)],
        outputs: &[u16],
        dp_region: Option<DpRegionId>,
    ) -> (CellId, Vec<Lit>) {
        let lits: Vec<Lit> = inputs.iter().map(|p| p.1).collect();
        let n_in = u32::try_from(inputs.len()).unwrap_or(u32::MAX);
        let n_out = u32::try_from(outputs.len()).unwrap_or(u32::MAX);
        let name = self.intern(name);
        let start = self.cells.master_pin.len();
        for (pin, _) in inputs {
            self.cells.master_pin.push(*pin);
        }
        for pin in outputs {
            self.cells.master_pin.push(*pin);
        }
        let r = self.push_cell(
            m,
            CellKind::Fixed,
            cell,
            name,
            &lits,
            n_in,
            n_out,
            dp_region,
        );
        self.cells.master_start.set(r.0.raw(), start);
        r
    }

    /// Adds an instance with `n_out` output nodes.
    pub(crate) fn raw_inst(
        &mut self,
        m: BModuleId,
        callee: BModuleId,
        name: &str,
        inputs: &[Lit],
        n_out: u32,
    ) -> (BInstId, Vec<Lit>) {
        let name = self.intern(name);
        let n_in = u32::try_from(inputs.len()).unwrap_or(u32::MAX);
        let start = self.insts.pin_lit.len();
        for l in inputs {
            self.insts.pin_lit.push(l.raw());
        }
        let id = self.insts.alive.push(true);
        self.insts.callee.push(callee.raw());
        self.insts.module.push(m.raw());
        if let Some(r) = self.rows_mut(m.index()) {
            r.insts.push(id);
        }
        self.insts.name.push(name);
        self.insts.pins.push([start, n_in]);
        self.insts.origin.push(0);
        if let Some(c) = self.ports_mut(callee.index()) {
            c[3] += 1;
        }
        let outs = (0..n_out)
            .map(|k| {
                Lit::from_raw(
                    self.push_node(m.raw(), NodeKind::InstOut, [id, k], None)
                        .raw()
                        << 1,
                )
            })
            .collect();
        (BInstId::new(id), outs)
    }

    // ---- queries ----

    /// The live modules, in ID order.
    #[must_use]
    pub fn modules(&self) -> Vec<BModuleId> {
        (0..self.modules.alive.len())
            .filter(|&i| *self.modules.alive.get(i))
            .map(BModuleId::new)
            .collect()
    }

    /// The name of a module.
    ///
    /// # Panics
    /// Panics when `m` is not a module of this value.
    #[must_use]
    pub fn module_name(&self, m: BModuleId) -> &str {
        self.str(BStrId::new(*self.modules.name.get(m.raw())))
    }

    /// A string of the pool.
    ///
    /// # Panics
    /// Panics when `s` is not a string of this value.
    #[must_use]
    pub fn str(&self, s: BStrId) -> &str {
        self.strings.get(s.raw())
    }

    /// The number of strings in the pool.
    #[must_use]
    pub fn str_count(&self) -> u32 {
        self.strings.len()
    }

    /// The number of nodes, live and dead, including node 0.
    #[must_use]
    pub fn node_count(&self) -> u32 {
        self.nodes.alive.len()
    }

    /// The number of cell nodes, live and dead.
    #[must_use]
    pub fn cell_count(&self) -> u32 {
        self.cells.alive.len()
    }

    /// Makes this value share no column chunk, no row list and no table with a clone of it: the
    /// next write copies nothing. For measurements that time edits on a fresh copy of a value.
    #[cfg(any(test, feature = "testing"))]
    #[doc(hidden)]
    pub fn unshare(&mut self) {
        fn own<T: Clone>(c: &mut Column<T>) {
            let chunks = (0..c.chunk_count()).map(|i| c.chunk(i).to_vec()).collect();
            *c = Column::from_chunks(chunks).unwrap_or_default();
        }
        own(&mut self.nodes.alive);
        own(&mut self.nodes.fanin);
        own(&mut self.nodes.kind);
        own(&mut self.nodes.module);
        own(&mut self.nodes.dp_region);
        own(&mut self.nodes.origin);
        own(&mut self.ports.driver);
        own(&mut self.seqs.data);
        let rows: Vec<Arc<ModRows>> = self.rows.iter().map(|r| Arc::new((**r).clone())).collect();
        self.rows = Arc::new(rows);
    }

    /// The rows of module `m`, or none for a module that does not exist.
    pub(crate) fn rows_of(&self, m: BModuleId) -> &ModRows {
        static EMPTY: ModRows = ModRows {
            nodes: Vec::new(),
            ports: Vec::new(),
            cells: Vec::new(),
            insts: Vec::new(),
            tris: Vec::new(),
            wires: Vec::new(),
            wire_owners: std::collections::BTreeMap::new(),
        };
        self.rows.get(m.index()).map_or(&EMPTY, |r| &**r)
    }

    /// The number of rows of module `m` in all tables, live and dead.
    #[cfg(test)]
    pub(crate) fn module_rows(&self, m: BModuleId) -> u64 {
        let r = self.rows_of(m);
        (r.nodes.len() + r.ports.len() + r.cells.len() + r.insts.len() + r.tris.len()) as u64
    }

    /// The rows of `list` for which `keep` holds, visiting `list` only.
    fn pick<T>(&self, list: &[u32], keep: impl Fn(u32) -> bool, make: fn(u32) -> T) -> Vec<T> {
        list.iter()
            .copied()
            .filter(|&i| {
                self.probes.rows.add(1);
                keep(i)
            })
            .map(make)
            .collect()
    }

    /// The live nodes of a module, in ID order. Node 0 is in no module. The cost follows
    /// the rows of the module, not the design.
    #[must_use]
    pub fn nodes_of(&self, m: BModuleId) -> Vec<NodeId> {
        self.pick(
            &self.rows_of(m).nodes,
            |i| *self.nodes.alive.get(i),
            NodeId::new,
        )
    }

    /// The ports of a module, in ID order. The cost follows the rows of the module.
    #[must_use]
    pub fn ports_of(&self, m: BModuleId) -> Vec<BPortId> {
        self.pick(
            &self.rows_of(m).ports,
            |i| *self.ports.dir.get(i) != BitPortDir::Inout,
            BPortId::new,
        )
    }

    /// The `inout` port bits of a module, in ID order. They are not in [`BitIr::ports_of`]:
    /// an `inout` port is not an input or an output. The cost follows the rows of the module.
    #[must_use]
    pub fn inouts_of(&self, m: BModuleId) -> Vec<BPortId> {
        self.pick(
            &self.rows_of(m).ports,
            |i| *self.ports.dir.get(i) == BitPortDir::Inout,
            BPortId::new,
        )
    }

    /// The live cell nodes of a module, in ID order. The cost follows the rows of the
    /// module.
    #[must_use]
    pub fn cells_of(&self, m: BModuleId) -> Vec<CellId> {
        self.pick(
            &self.rows_of(m).cells,
            |i| *self.cells.alive.get(i),
            CellId::new,
        )
    }

    /// The live instances of a module, in ID order. The cost follows the rows of the
    /// module.
    #[must_use]
    pub fn insts_of(&self, m: BModuleId) -> Vec<BInstId> {
        self.pick(
            &self.rows_of(m).insts,
            |i| *self.insts.alive.get(i),
            BInstId::new,
        )
    }

    /// The live tri-state port nodes of a module, in ID order. The cost follows the rows of
    /// the module.
    #[must_use]
    pub fn tris_of(&self, m: BModuleId) -> Vec<TriId> {
        self.pick(
            &self.rows_of(m).tris,
            |i| *self.tris.alive.get(i),
            TriId::new,
        )
    }

    /// The kind of a node.
    ///
    /// # Panics
    /// Panics when `n` is not a node of this value.
    #[must_use]
    pub fn node_kind(&self, n: NodeId) -> NodeKind {
        *self.nodes.kind.get(n.raw())
    }

    /// Whether a node is live; false for an id that is not a node of this value (the node of a
    /// dead register after a compaction is [`NONE`]).
    #[must_use]
    pub fn is_alive(&self, n: NodeId) -> bool {
        n.raw() < self.nodes.alive.len() && *self.nodes.alive.get(n.raw())
    }

    /// The module of a node, or `None` for node 0.
    ///
    /// # Panics
    /// Panics when `n` is not a node of this value.
    #[must_use]
    pub fn node_module(&self, n: NodeId) -> Option<BModuleId> {
        match *self.nodes.module.get(n.raw()) {
            NONE => None,
            m => Some(BModuleId::new(m)),
        }
    }

    /// The two stored fanin values of a node as literals. For `and` and `xor` these are the
    /// operands; for other kinds they are `[port or element, pin]` and not literals.
    ///
    /// # Panics
    /// Panics when `n` is not a node of this value.
    #[must_use]
    pub fn fanins(&self, n: NodeId) -> [Lit; 2] {
        self.nodes.fanin.get(n.raw()).map(Lit::from_raw)
    }

    /// The datapath region tag of a node.
    ///
    /// # Panics
    /// Panics when `n` is not a node of this value.
    #[must_use]
    pub fn node_dp_region(&self, n: NodeId) -> Option<DpRegionId> {
        *self.nodes.dp_region.get(n.raw())
    }

    /// The sequential element of a `dff`, `latch` or `clock_gate` node.
    ///
    /// # Panics
    /// Panics when `n` is not a node of this value.
    #[must_use]
    pub fn seq_of(&self, n: NodeId) -> Option<SeqId> {
        self.node_kind(n)
            .is_seq()
            .then(|| SeqId::new(self.nodes.fanin.get(n.raw())[0]))
    }

    /// A sequential element with typed fields. The node of a dead register that a compaction
    /// dropped is [`NONE`], which is no node of this value: ask [`BitIr::seq_live`] first, or
    /// [`BitIr::is_alive`] of the node (false for it).
    ///
    /// # Panics
    /// Panics when `s` is not an element of this value.
    #[must_use]
    pub fn seq_info(&self, s: SeqId) -> SeqInfo {
        let i = s.raw();
        let kind = *self.seqs.kind.get(i);
        let [c0, c1] = *self.seqs.ctrl.get(i);
        let opt = |v: u32| (v != NONE).then(|| Lit::from_raw(v));
        let flags = *self.seqs.flags.get(i);
        let ctrl = |v: u32, bit: u8| {
            opt(v).map(|l| {
                let sr = if flags & bit != 0 {
                    SetReset::Set
                } else {
                    SetReset::Reset
                };
                (l, sr)
            })
        };
        let (clk, en) = if kind == NodeKind::Latch {
            (None, opt(c0))
        } else {
            (opt(c0), opt(c1))
        };
        SeqInfo {
            kind,
            node: NodeId::new(*self.seqs.node.get(i)),
            clk,
            en,
            data: Lit::from_raw(*self.seqs.data.get(i)),
            async_ctrl: ctrl(*self.seqs.async_.get(i), ASYNC_SETS),
            sync_ctrl: ctrl(*self.seqs.sync.get(i), SYNC_SETS),
            keep: flags & SEQ_KEEP != 0,
        }
    }

    /// Sets or clears the keep flag of the sequential element `s`.
    ///
    /// # Panics
    /// Panics when `s` is not an element of this value.
    pub fn set_seq_keep(&mut self, s: SeqId, keep: bool) {
        let flags = *self.seqs.flags.get(s.raw());
        let flags = if keep {
            flags | SEQ_KEEP
        } else {
            flags & !SEQ_KEEP
        };
        self.seqs.flags.set(s.raw(), flags);
    }

    /// The kind of a cell node.
    ///
    /// # Panics
    /// Panics when `c` is not a cell of this value.
    #[must_use]
    pub fn cell_kind(&self, c: CellId) -> CellKind {
        *self.cells.kind.get(c.raw())
    }

    /// The datapath region tag of a cell, if any. A cell's output nodes carry the same tag.
    ///
    /// # Panics
    /// Panics when `c` is not a cell of this value.
    #[must_use]
    pub fn cell_dp_region(&self, c: CellId) -> Option<DpRegionId> {
        *self.cells.dp_region.get(c.raw())
    }

    /// The library cell a cell node is bound to.
    ///
    /// # Panics
    /// Panics when `c` is not a cell of this value.
    #[must_use]
    pub fn cell_libcell(&self, c: CellId) -> LibCellId {
        LibCellId::new(*self.cells.libcell.get(c.raw()))
    }

    /// The name of a cell node: the instance name of a fixed cell, empty for another kind.
    ///
    /// # Panics
    /// Panics when `c` is not a cell of this value.
    #[must_use]
    pub fn cell_name(&self, c: CellId) -> BStrId {
        BStrId::new(*self.cells.name.get(c.raw()))
    }

    /// The number of output pins of a cell node.
    ///
    /// # Panics
    /// Panics when `c` is not a cell of this value.
    #[must_use]
    pub fn cell_output_count(&self, c: CellId) -> u32 {
        *self.cells.n_out.get(c.raw())
    }

    /// The master pin index of each input, then of each output, of a fixed cell, in the order
    /// of [`BitIr::cell_inputs`] and of the output nodes. Both lists are empty for a cell
    /// that is not fixed, and when the rows do not fit the pool (the verifier reports that).
    ///
    /// # Panics
    /// Panics when `c` is not a cell of this value.
    #[must_use]
    pub fn cell_master_pins(&self, c: CellId) -> (Vec<u16>, Vec<u16>) {
        let i = c.raw();
        let start = *self.cells.master_start.get(i);
        if *self.cells.kind.get(i) != CellKind::Fixed || start == NONE {
            return (Vec::new(), Vec::new());
        }
        let n_in = u64::from(self.cells.pins.get(i)[1]);
        let n_out = u64::from(*self.cells.n_out.get(i));
        let mid = u64::from(start) + n_in;
        let end = mid + n_out;
        if end > u64::from(self.cells.master_pin.len()) {
            return (Vec::new(), Vec::new());
        }
        let pins = |from: u64, to: u64| {
            (from..to)
                .map(|k| *self.cells.master_pin.get(u32::try_from(k).unwrap_or(0)))
                .collect()
        };
        (pins(u64::from(start), mid), pins(mid, end))
    }

    /// The name of a sequential element.
    ///
    /// # Panics
    /// Panics when `s` is not an element of this value.
    #[must_use]
    pub fn seq_name(&self, s: SeqId) -> BStrId {
        BStrId::new(*self.seqs.name.get(s.raw()))
    }

    /// The inputs of a cell node in pin order.
    ///
    /// # Panics
    /// Panics when `c` is not a cell of this value.
    #[must_use]
    pub fn cell_inputs(&self, c: CellId) -> Vec<Lit> {
        let [start, count] = *self.cells.pins.get(c.raw());
        (start..start + count)
            .map(|i| Lit::from_raw(*self.cells.pin_lit.get(i)))
            .collect()
    }

    /// The module an instance instantiates.
    ///
    /// # Panics
    /// Panics when `i` is not an instance of this value.
    #[must_use]
    pub fn inst_callee(&self, i: BInstId) -> BModuleId {
        BModuleId::new(*self.insts.callee.get(i.raw()))
    }

    /// The name of an instance.
    ///
    /// # Panics
    /// Panics when `i` is not an instance of this value.
    #[must_use]
    pub fn inst_name(&self, i: BInstId) -> BStrId {
        BStrId::new(*self.insts.name.get(i.raw()))
    }

    /// The inputs of an instance in port order.
    ///
    /// # Panics
    /// Panics when `i` is not an instance of this value.
    #[must_use]
    pub fn inst_inputs(&self, i: BInstId) -> Vec<Lit> {
        let [start, count] = *self.insts.pins.get(i.raw());
        (start..start + count)
            .map(|k| Lit::from_raw(*self.insts.pin_lit.get(k)))
            .collect()
    }

    /// The enable of a tri-state port node.
    ///
    /// # Panics
    /// Panics when `t` is not a tri-state port node of this value.
    #[must_use]
    pub fn tri_en(&self, t: TriId) -> Lit {
        Lit::from_raw(*self.tris.en.get(t.raw()))
    }

    /// The data of a tri-state port node.
    ///
    /// # Panics
    /// Panics when `t` is not a tri-state port node of this value.
    #[must_use]
    pub fn tri_data(&self, t: TriId) -> Lit {
        Lit::from_raw(*self.tris.data.get(t.raw()))
    }

    /// The library cell of a tri-state port node.
    ///
    /// # Panics
    /// Panics when `t` is not a tri-state port node of this value.
    #[must_use]
    pub fn tri_cell(&self, t: TriId) -> LibCellId {
        LibCellId::new(*self.tris.cell.get(t.raw()))
    }

    // ---- edits ----

    /// Every slot that holds a literal and belongs to a live row.
    fn slots_from(&self, from: BitMark) -> impl Iterator<Item = Slot> + '_ {
        self.slots_between(from, self.mark())
    }

    /// Every slot of a live row among the rows in `from..to` of each table.
    fn slots_between(&self, from: BitMark, to: BitMark) -> impl Iterator<Item = Slot> + '_ {
        let slots = self.probes.slots.clone();
        let fanins = (from.nodes..to.nodes)
            .filter(|&i| {
                *self.nodes.alive.get(i)
                    && matches!(self.nodes.kind.get(i), NodeKind::And | NodeKind::Xor)
            })
            .flat_map(|i| [Slot::Fanin(i, 0), Slot::Fanin(i, 1)]);
        let seqs = (from.seqs..to.seqs)
            .filter(|&s| self.is_alive(NodeId::new(*self.seqs.node.get(s))))
            .flat_map(|s| {
                [
                    Slot::SeqCtrl(s, 0),
                    Slot::SeqCtrl(s, 1),
                    Slot::SeqData(s),
                    Slot::SeqAsync(s),
                    Slot::SeqSync(s),
                ]
            });
        let cells = (from.cells..to.cells)
            .filter(|&c| *self.cells.alive.get(c))
            .flat_map(|c| {
                let [start, count] = *self.cells.pins.get(c);
                (start..start + count).map(Slot::CellPin)
            });
        let insts = (from.insts..to.insts)
            .filter(|&c| *self.insts.alive.get(c))
            .flat_map(|c| {
                let [start, count] = *self.insts.pins.get(c);
                (start..start + count).map(Slot::InstPin)
            });
        let ports = (from.ports..to.ports)
            .filter(|&p| {
                *self.ports.dir.get(p) == BitPortDir::Out && {
                    // The ports of a dead module have no live flag; they read nothing.
                    let m = *self.ports.module.get(p);
                    m >= self.modules.alive.len() || *self.modules.alive.get(m)
                }
            })
            .map(Slot::PortDriver);
        let tris = (from.tris..to.tris)
            .filter(|&t| *self.tris.alive.get(t))
            .flat_map(|t| [Slot::TriEn(t), Slot::TriData(t)]);
        fanins
            .chain(seqs)
            .chain(cells)
            .chain(insts)
            .chain(ports)
            .chain(tris)
            .inspect(move |_| slots.add(1))
    }

    /// The number of slots the scan from `from` visits.
    #[cfg(test)]
    pub(crate) fn slot_count_from(&self, from: BitMark) -> usize {
        self.slots_from(from).count()
    }

    pub(crate) fn slots(&self) -> impl Iterator<Item = Slot> + '_ {
        self.slots_from(BitMark::default())
    }

    pub(crate) fn read(&self, s: Slot) -> u32 {
        match s {
            Slot::Fanin(i, k) => self.nodes.fanin.get(i)[k],
            Slot::SeqCtrl(i, k) => self.seqs.ctrl.get(i)[k],
            Slot::SeqData(i) => *self.seqs.data.get(i),
            Slot::SeqAsync(i) => *self.seqs.async_.get(i),
            Slot::SeqSync(i) => *self.seqs.sync.get(i),
            Slot::CellPin(i) => *self.cells.pin_lit.get(i),
            Slot::InstPin(i) => *self.insts.pin_lit.get(i),
            Slot::PortDriver(i) => *self.ports.driver.get(i),
            Slot::TriEn(i) => *self.tris.en.get(i),
            Slot::TriData(i) => *self.tris.data.get(i),
        }
    }

    /// Writes a slot and, for an operand, sorts its row again.
    fn write(&mut self, s: Slot, v: u32) {
        self.write_raw(s, v);
        if let Slot::Fanin(i, _) = s {
            self.sort_fanin(i);
        }
    }

    /// Operands stay sorted, so an edit and a build give the same node.
    fn sort_fanin(&mut self, i: u32) {
        let mut f = *self.nodes.fanin.get(i);
        if f[0] > f[1] {
            f.swap(0, 1);
            self.nodes.fanin.set(i, f);
        }
    }

    /// Writes a slot without sorting, so a caller that rewrites both operands of a row can
    /// sort once at the end.
    fn write_raw(&mut self, s: Slot, v: u32) {
        match s {
            Slot::Fanin(i, k) => {
                let mut f = *self.nodes.fanin.get(i);
                f[k] = v;
                self.nodes.fanin.set(i, f);
            }
            Slot::SeqCtrl(i, k) => {
                let mut f = *self.seqs.ctrl.get(i);
                f[k] = v;
                self.seqs.ctrl.set(i, f);
            }
            Slot::SeqData(i) => self.seqs.data.set(i, v),
            Slot::SeqAsync(i) => self.seqs.async_.set(i, v),
            Slot::SeqSync(i) => self.seqs.sync.set(i, v),
            Slot::CellPin(i) => self.cells.pin_lit.set(i, v),
            Slot::InstPin(i) => self.insts.pin_lit.set(i, v),
            Slot::PortDriver(i) => self.ports.driver.set(i, v),
            Slot::TriEn(i) => self.tris.en.set(i, v),
            Slot::TriData(i) => self.tris.data.set(i, v),
        }
    }

    fn uses(&self, s: Slot, node: u32) -> bool {
        let v = self.read(s);
        v != NONE && v >> 1 == node
    }

    fn check_node(&self, n: NodeId) -> Result<(), Diagnostic> {
        if n.raw() >= self.nodes.alive.len() {
            Err(Diagnostic::new(DB0002, format!("{n} is out of range")))
        } else if !*self.nodes.alive.get(n.raw()) {
            Err(Diagnostic::new(DB0001, format!("{n} is deleted")))
        } else {
            Ok(())
        }
    }

    /// Sets operand `i` (0 or 1) of an `and` or `xor` node, then sorts the two operands. A
    /// complemented literal on an `xor` is stored as given: the node computes the XOR of its
    /// two literals. An edit can make a loop through logic; this does not check for one.
    ///
    /// # Errors
    /// `DB0001` or `DB0002` for a dead or missing node, `BIT0101` when the node is not an
    /// `and` or `xor`, `i` is above 1, or the literal is not valid in the node's module.
    pub fn set_fanin(&mut self, node: NodeId, i: usize, l: Lit) -> Result<(), Diagnostic> {
        self.check_node(node)?;
        if !matches!(self.node_kind(node), NodeKind::And | NodeKind::Xor) || i > 1 {
            return Err(bit0101(format!(
                "{node} has no operand {i} (only and and xor nodes have operands 0 and 1)"
            )));
        }
        self.check_lit(BModuleId::new(*self.nodes.module.get(node.raw())), l)?;
        self.write(Slot::Fanin(node.raw(), i), l.raw());
        Ok(())
    }

    /// Sets the driver of an output port bit of module `m`.
    ///
    /// # Errors
    /// `DB0001` or `DB0002` for a dead or missing module, `BIT0101` when `port` is not an
    /// output port bit of `m` (a tri-state output has a node and no literal) or the literal is
    /// not valid in `m`.
    pub fn set_port_driver(
        &mut self,
        m: BModuleId,
        port: BPortId,
        l: Lit,
    ) -> Result<(), Diagnostic> {
        self.check_module(m)?;
        if self.rows_of(m).ports.binary_search(&port.raw()).is_err()
            || *self.ports.dir.get(port.raw()) != BitPortDir::Out
        {
            return Err(bit0101(format!("{port} is not an output port bit of {m}")));
        }
        self.check_lit(m, l)?;
        self.write(Slot::PortDriver(port.raw()), l.raw());
        Ok(())
    }

    /// Sets input pin `pin` (in the port order of the callee) of an instance.
    ///
    /// # Errors
    /// `DB0001` or `DB0002` for a dead or missing instance, `BIT0101` when `pin` is out of
    /// range or the literal is not valid in the module of the instance.
    pub fn set_inst_input(&mut self, inst: BInstId, pin: u32, l: Lit) -> Result<(), Diagnostic> {
        if inst.raw() >= self.insts.alive.len() {
            return Err(Diagnostic::new(DB0002, format!("{inst} does not exist")));
        }
        if !*self.insts.alive.get(inst.raw()) {
            return Err(Diagnostic::new(DB0001, format!("{inst} is dead")));
        }
        let [start, count] = *self.insts.pins.get(inst.raw());
        if pin >= count {
            return Err(bit0101(format!("{inst} has no input pin {pin}")));
        }
        self.check_lit(BModuleId::new(*self.insts.module.get(inst.raw())), l)?;
        self.write(Slot::InstPin(start + pin), l.raw());
        Ok(())
    }

    /// Moves the role literals of the arithmetic regions that name a replaced node to the
    /// replacement (same function), so a pass that replaces a node keeps the mark. One pass
    /// over the role literals, nothing when there are none.
    pub(crate) fn follow_arith(&mut self, pairs: &[(Lit, Lit)]) -> u32 {
        if self.arith.is_empty() || pairs.is_empty() {
            return 0;
        }
        let map: std::collections::HashMap<u32, (Lit, Lit)> = pairs
            .iter()
            .map(|&(o, n)| (o.node().raw(), (o, n)))
            .collect();
        let hit =
            |ports: &Vec<(Role, Lit)>| ports.iter().any(|(_, l)| map.contains_key(&l.node().raw()));
        if !self.arith.values().any(hit) {
            return 0;
        }
        let mut moved = 0u32;
        for ports in Arc::make_mut(&mut self.arith).values_mut() {
            for (_, l) in ports.iter_mut() {
                if let Some(&(old, new)) = map.get(&l.node().raw()) {
                    *l = Lit::from_raw(new.raw() ^ ((l.raw() ^ old.raw()) & 1));
                    moved += 1;
                }
            }
        }
        moved
    }

    /// Drops the role literals of the arithmetic regions that name a node in `nodes` (the node
    /// of each literal; ascending or not), and returns how many roles it dropped. A session
    /// calls it when the replacement of a node did not survive the session.
    pub(crate) fn drop_arith(&mut self, nodes: &[Lit]) -> u32 {
        if self.arith.is_empty() || nodes.is_empty() {
            return 0;
        }
        let set: std::collections::HashSet<u32> = nodes.iter().map(|l| l.node().raw()).collect();
        let hit =
            |ports: &Vec<(Role, Lit)>| ports.iter().any(|(_, l)| set.contains(&l.node().raw()));
        if !self.arith.values().any(hit) {
            return 0;
        }
        let mut dropped = 0u32;
        for ports in Arc::make_mut(&mut self.arith).values_mut() {
            let before = ports.len();
            ports.retain(|(_, l)| !set.contains(&l.node().raw()));
            dropped += u32::try_from(before - ports.len()).unwrap_or(u32::MAX);
        }
        dropped
    }

    /// Replaces every use of `old` by `new`, and every use of `!old` by `!new`. The uses are
    /// operands, sequential element inputs, cell and instance inputs, output port drivers
    /// and tri-state enables and data. Every slot of the row that defines `new` is left
    /// alone (its operands, the inputs of its sequential element, cell or instance), so a
    /// replacement never makes a node read itself. `new` must not be in the transitive
    /// fanout of `old` through logic, or the edit makes a loop; this does not check for one.
    /// Returns the number of uses replaced.
    ///
    /// # Errors
    /// `DB0001` or `DB0002` for a dead or missing `old`, `BIT0101` when `old` is node 0, when
    /// `new` is not valid in the module of `old`, or when both are the same node with
    /// another polarity.
    pub fn replace_uses(&mut self, old: Lit, new: Lit) -> Result<u32, Diagnostic> {
        self.check_node(old.node())?;
        let o = old.node().raw();
        if o == 0 {
            return Err(bit0101("the constant cannot be replaced".to_owned()));
        }
        self.check_lit(BModuleId::new(*self.nodes.module.get(o)), new)?;
        if new.node() == old.node() {
            return if new == old {
                Ok(0)
            } else {
                Err(bit0101(format!(
                    "{} cannot be replaced by itself with another polarity",
                    old.node()
                )))
            };
        }
        let n = new.node().raw();
        let own = self.owner_of(n);
        let hits: Vec<Slot> = self
            .slots()
            .filter(|&s| self.uses(s, o) && !own.is_some_and(|w| self.owns(w, s)))
            .collect();
        let count = u32::try_from(hits.len()).unwrap_or(NONE);
        // Slots were found before any write. Rewrite them in place and sort each touched
        // operand row once at the end, so the second operand of a row is not misplaced.
        let mut rows = Vec::new();
        for s in hits {
            let u = self.read(s);
            self.write_raw(s, new.raw() ^ ((u ^ old.raw()) & 1));
            if let Slot::Fanin(i, _) = s {
                rows.push(i);
            }
        }
        for i in rows {
            self.sort_fanin(i);
        }
        self.follow_arith(&[(old, new)]);
        Ok(count)
    }

    /// [`BitIr::replace_uses`] for several pairs in one pass over the slots, with the same
    /// result as the calls in order. The pairs must be independent: no old node twice and no
    /// new node that is an old node of a pair (the calls would chain). Pairs with
    /// `new == old` are skipped. Nothing changes on an error.
    ///
    /// # Errors
    /// As `replace_uses` for each pair, and `BIT0101` for a pair that is not independent.
    pub fn replace_uses_many(&mut self, pairs: &[(Lit, Lit)]) -> Result<u32, Diagnostic> {
        let mut map: BTreeMap<u32, (Lit, Lit, Option<Owner>)> = BTreeMap::new();
        for &(old, new) in pairs {
            self.check_node(old.node())?;
            let o = old.node().raw();
            if o == 0 {
                return Err(bit0101("the constant cannot be replaced".to_owned()));
            }
            self.check_lit(BModuleId::new(*self.nodes.module.get(o)), new)?;
            if new.node() == old.node() {
                if new == old {
                    continue;
                }
                return Err(bit0101(format!(
                    "{} cannot be replaced by itself with another polarity",
                    old.node()
                )));
            }
            let own = self.owner_of(new.node().raw());
            if map.insert(o, (old, new, own)).is_some() {
                return Err(bit0101(format!("{} is replaced twice", old.node())));
            }
        }
        if let Some((_, new, _)) = map.values().find(|v| map.contains_key(&v.1.node().raw())) {
            return Err(bit0101(format!(
                "{} is replaced and also a replacement",
                new.node()
            )));
        }
        let hits: Vec<(Slot, u32)> = self
            .slots()
            .filter_map(|s| {
                let u = self.read(s);
                if u == NONE {
                    return None;
                }
                let &(old, new, own) = map.get(&(u >> 1))?;
                if own.is_some_and(|w| self.owns(w, s)) {
                    return None;
                }
                Some((s, new.raw() ^ ((u ^ old.raw()) & 1)))
            })
            .collect();
        let count = u32::try_from(hits.len()).unwrap_or(NONE);
        let mut rows = Vec::new();
        for (s, v) in hits {
            self.write_raw(s, v);
            if let Slot::Fanin(i, _) = s {
                rows.push(i);
            }
        }
        for i in rows {
            self.sort_fanin(i);
        }
        let moved: Vec<(Lit, Lit)> = map.values().map(|&(o, n, _)| (o, n)).collect();
        self.follow_arith(&moved);
        Ok(count)
    }

    /// The reads of each node of `nodes`, in one pass over the live rows of the design: for
    /// each node, in the order of `nodes`, the `and` and `xor` nodes that read it (one entry
    /// per operand, in row order) and the number of all other reads (inputs of sequential
    /// elements, cell and instance pins, port drivers, tri-state pins). The cost is one pass
    /// over the design, so call it once for a pass over the whole design, never per module.
    #[must_use]
    pub fn reads_of(&self, nodes: &[NodeId]) -> Vec<(Vec<NodeId>, u32)> {
        let index: BTreeMap<u32, usize> = nodes
            .iter()
            .enumerate()
            .map(|(k, n)| (n.raw(), k))
            .collect();
        let mut out: Vec<(Vec<NodeId>, u32)> = vec![(Vec::new(), 0); nodes.len()];
        for s in self.slots() {
            let v = self.read(s);
            if v == NONE {
                continue;
            }
            let Some(&k) = index.get(&(v >> 1)) else {
                continue;
            };
            match s {
                Slot::Fanin(i, _) => out[k].0.push(NodeId::new(i)),
                _ => out[k].1 += 1,
            }
        }
        out
    }

    /// Resolves placeholders in one pass over all slots. Each pair is a placeholder and the
    /// literal that takes its place: the placeholder is an `and` node of two constant 1
    /// literals (made by `and(TRUE, TRUE)`), every use of it, complemented or not, becomes a
    /// use of the literal, and the placeholder is killed. A literal that is itself a
    /// placeholder of the list is followed. Unlike [`BitIr::replace_uses`], the slots of the
    /// row that defines the literal are replaced too, so a register can read its own output.
    /// Returns the number of uses replaced. Nothing changes on an error.
    ///
    /// # Errors
    /// `DB0001` or `DB0002` for a dead or missing placeholder, `BIT0101` when a placeholder
    /// is not an `and` of two constant 1 literals, is listed twice, when a literal is not
    /// valid in the module of its placeholder, or when the literals form a cycle of
    /// placeholders.
    pub fn resolve_placeholders(&mut self, pairs: &[(NodeId, Lit)]) -> Result<u32, Diagnostic> {
        self.resolve_placeholders_from(BitMark::default(), pairs)
    }

    /// The row counts of every table now. Take it right before [`BitIr::add_module`] and
    /// hand it to [`BitIr::resolve_placeholders_since`].
    #[must_use]
    pub fn mark(&self) -> BitMark {
        BitMark {
            modules: self.modules.alive.len(),
            nodes: self.nodes.alive.len(),
            seqs: self.seqs.node.len(),
            cells: self.cells.alive.len(),
            insts: self.insts.alive.len(),
            ports: self.ports.dir.len(),
            tris: self.tris.alive.len(),
            compactions: self.compactions,
        }
    }

    /// [`BitIr::resolve_placeholders`] that reads only the rows added since `since`, so the
    /// cost follows the module that was built and not the design so far. The caller
    /// guarantees that every row that can use a placeholder of `pairs` is at or after
    /// `since`: the module of every placeholder was added after the mark, which holds for
    /// the module that the mark was taken before.
    ///
    /// # Errors
    /// As [`BitIr::resolve_placeholders`]; also `BIT0114` for a placeholder in a module that
    /// is older than the mark.
    pub fn resolve_placeholders_since(
        &mut self,
        since: BitMark,
        pairs: &[(NodeId, Lit)],
    ) -> Result<u32, Diagnostic> {
        if since.compactions != self.compactions {
            return Err(Diagnostic::new(
                BIT0125,
                format!(
                    "the mark was taken before {} compaction(s) of the value: its row counts are stale",
                    self.compactions - since.compactions.min(self.compactions)
                ),
            ));
        }
        for (h, _) in pairs {
            if h.raw() < self.nodes.alive.len() && *self.nodes.module.get(h.raw()) < since.modules {
                return Err(Diagnostic::new(
                    BIT0114,
                    format!("{h} is in a module that is older than the mark"),
                ));
            }
        }
        self.resolve_placeholders_from(since, pairs)
    }

    fn resolve_placeholders_from(
        &mut self,
        from: BitMark,
        pairs: &[(NodeId, Lit)],
    ) -> Result<u32, Diagnostic> {
        if pairs.is_empty() {
            return Ok(0);
        }
        let mut map: BTreeMap<u32, u32> = BTreeMap::new();
        for (holder, new) in pairs {
            self.check_node(*holder)?;
            let h = holder.raw();
            let is_holder = *self.nodes.kind.get(h) == NodeKind::And
                && *self.nodes.fanin.get(h) == [Lit::TRUE.raw(); 2];
            if h == 0 || !is_holder {
                return Err(bit0101(format!("{holder} is not a placeholder")));
            }
            self.check_lit(BModuleId::new(*self.nodes.module.get(h)), *new)?;
            if map.insert(h, new.raw()).is_some() {
                return Err(bit0101(format!("{holder} is listed twice")));
            }
        }
        // Follow a literal that is a placeholder itself, at most once per entry.
        let mut resolved: BTreeMap<u32, u32> = BTreeMap::new();
        for (&h, &raw) in &map {
            let mut cur = raw;
            for _ in 0..=map.len() {
                match map.get(&(cur >> 1)) {
                    Some(&next) => cur = next ^ (cur & 1),
                    None => break,
                }
            }
            if map.contains_key(&(cur >> 1)) {
                return Err(bit0101(format!(
                    "{} is in a cycle of placeholders",
                    NodeId::new(h)
                )));
            }
            resolved.insert(h, cur);
        }
        let hits: Vec<Slot> = self
            .slots_from(from)
            .filter(|&s| {
                let v = self.read(s);
                v != NONE && resolved.contains_key(&(v >> 1))
            })
            .collect();
        let count = u32::try_from(hits.len()).unwrap_or(NONE);
        let mut rows = Vec::new();
        for s in hits {
            let u = self.read(s);
            let new = resolved[&(u >> 1)];
            self.write_raw(s, new ^ (u & 1));
            if let Slot::Fanin(i, _) = s {
                rows.push(i);
            }
        }
        for i in rows {
            self.sort_fanin(i);
        }
        for &h in resolved.keys() {
            self.nodes.alive.set(h, false);
        }
        Ok(count)
    }

    /// The row that defines the output node `n`, if any.
    fn owner_of(&self, n: u32) -> Option<Owner> {
        let first = self.nodes.fanin.get(n)[0];
        match self.nodes.kind.get(n) {
            NodeKind::And | NodeKind::Xor => Some(Owner::Node(n)),
            NodeKind::Dff | NodeKind::Latch | NodeKind::ClockGate => Some(Owner::Seq(first)),
            NodeKind::CellOut => Some(Owner::Cell(first)),
            NodeKind::InstOut => Some(Owner::Inst(first)),
            NodeKind::Const0 | NodeKind::Input => None,
        }
    }

    /// Whether `s` is a slot of the row `o`.
    fn owns(&self, o: Owner, s: Slot) -> bool {
        let in_range = |pins: [u32; 2], p: u32| (pins[0]..pins[0] + pins[1]).contains(&p);
        match (o, s) {
            (Owner::Node(n), Slot::Fanin(i, _)) => n == i,
            (
                Owner::Seq(q),
                Slot::SeqCtrl(i, _) | Slot::SeqData(i) | Slot::SeqAsync(i) | Slot::SeqSync(i),
            ) => q == i,
            (Owner::Cell(c), Slot::CellPin(p)) => in_range(*self.cells.pins.get(c), p),
            (Owner::Inst(c), Slot::InstPin(p)) => in_range(*self.insts.pins.get(c), p),
            _ => false,
        }
    }

    /// Marks an `and`, `xor`, `dff`, `latch` or `clock_gate` node dead. Its row stays, so IDs
    /// are not reused. The slots of the node's own row are not uses, so a flop that only
    /// feeds itself can be removed. Loops through logic are the verifier's concern, not
    /// checked here.
    ///
    /// # Errors
    /// `DB0002` for a missing node, `BIT0003` for node 0, `DB0001` for a dead node, `BIT0005`
    /// for an `input`, `cell_out` or `inst_out` node (an input belongs to its port; remove a
    /// cell with [`BitIr::kill_cell`] and an instance with [`BitIr::kill_inst`]) and `BIT0001`
    /// when a live row still reads the node.
    pub fn kill_node(&mut self, node: NodeId) -> Result<(), Diagnostic> {
        if node.raw() >= self.nodes.alive.len() {
            return Err(Diagnostic::new(DB0002, format!("{node} is out of range")));
        }
        if node.raw() == 0 {
            return Err(Diagnostic::new(
                BIT0003,
                "node 0 is the constant and cannot be removed",
            ));
        }
        self.check_node(node)?;
        let Some(owner) = self.owner_of(node.raw()) else {
            return Err(Diagnostic::new(
                BIT0005,
                format!("{node} is an input node of its port and cannot be removed"),
            ));
        };
        if matches!(owner, Owner::Cell(_) | Owner::Inst(_)) {
            return Err(Diagnostic::new(
                BIT0005,
                format!("{node} is an output of a cell or instance; use kill_cell or kill_inst"),
            ));
        }
        if self
            .slots()
            .any(|s| self.uses(s, node.raw()) && !self.owns(owner, s))
        {
            return Err(Diagnostic::new(BIT0001, format!("{node} still has users")));
        }
        self.nodes.alive.set(node.raw(), false);
        Ok(())
    }

    /// The live `and`, `xor`, `dff`, `latch` and `clock_gate` nodes that nothing reads, in ID
    /// order: the nodes that no output port bit, tri-state port node, cell input or instance
    /// input reaches through the operands, clocks, enables, data and controls of live rows.
    /// A register read only by itself or by other unread registers is unread. An output of
    /// an instance or a cell, and every port, count as read, so nothing leaves a module
    /// boundary. One pass over the live rows, linear in the size of the value.
    ///
    /// [`BitIr::kill_nodes`] removes the whole list.
    ///
    /// # Errors
    /// `BIT0101` when a live row holds a literal of a node that does not exist (a value that
    /// the verifier refuses).
    pub fn unread_nodes(&self) -> Result<Vec<NodeId>, Diagnostic> {
        self.unread_nodes_with_roots(&[])
    }

    /// As [`BitIr::unread_nodes`], with the nodes `roots` counted as read too, and so
    /// everything they read.
    ///
    /// # Errors
    /// `BIT0101` as for [`BitIr::unread_nodes`], and for a root that is not a node of this
    /// value.
    pub fn unread_nodes_with_roots(&self, roots: &[NodeId]) -> Result<Vec<NodeId>, Diagnostic> {
        self.unread_walk(roots, None, &[])
    }

    /// As [`BitIr::unread_nodes_with_roots`], but across the instance tree. One backward walk
    /// from the output port bits of the top modules (the modules that nothing instantiates, and
    /// `tops`) and from the cell and tri-state pins and `roots`. An instance input is not a
    /// root: it is read when the callee reads the matching input port bit, and an output port
    /// bit of a callee is read when an instance output node of it is read, in any module. So a
    /// loop through a child (parent register, child input, child register, child output, parent
    /// register) is unread when nothing outside reads it. Registers are per module, not per
    /// instance, so a callee node is read when any instance of it reads. Each node is marked
    /// once; an input node marks the pin of every instance of its module once, so the cost is
    /// linear in the rows of the value. Serial: the walk is one worklist over a graph whose
    /// shape the data decides.
    ///
    /// # Errors
    /// `BIT0101` as for [`BitIr::unread_nodes`].
    pub fn unread_nodes_across(
        &self,
        roots: &[NodeId],
        tops: &[BModuleId],
    ) -> Result<Vec<NodeId>, Diagnostic> {
        self.unread_walk(roots, Some(tops), &[])
    }

    /// As [`BitIr::unread_nodes_across`], with the modules `kept` as boundaries the walk does
    /// not cross: the output port bits of a kept module are roots (as for a top), and so are
    /// the pins of every instance of a kept module, which the callee does not have to read. So
    /// no unread fact passes a kept boundary in either direction.
    ///
    /// # Errors
    /// `BIT0101` as for [`BitIr::unread_nodes`].
    pub fn unread_nodes_across_kept(
        &self,
        roots: &[NodeId],
        tops: &[BModuleId],
        kept: &[BModuleId],
    ) -> Result<Vec<NodeId>, Diagnostic> {
        let all: Vec<BModuleId> = tops.iter().chain(kept).copied().collect();
        self.unread_walk(roots, Some(&all), kept)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one marking loop with a case per node kind"
    )]
    fn unread_walk(
        &self,
        roots: &[NodeId],
        across: Option<&[BModuleId]>,
        kept: &[BModuleId],
    ) -> Result<Vec<NodeId>, Diagnostic> {
        /// Marks the node of `v`; false when the literal names no node.
        fn mark(v: u32, live: &mut [bool], stack: &mut Vec<u32>) -> bool {
            if v == NONE {
                return true;
            }
            let k = v >> 1;
            match live.get_mut(k as usize) {
                None => false,
                Some(l) => {
                    if !*l {
                        *l = true;
                        stack.push(k);
                    }
                    true
                }
            }
        }
        let mut valid = true;
        let mut live = vec![false; self.nodes.alive.len() as usize];
        let mut stack: Vec<u32> = Vec::new();
        for r in roots {
            valid &= mark(r.raw() << 1, &mut live, &mut stack);
        }
        let h = across.map(|t| self.hier_index(t));
        for s in self.slots() {
            let root = match s {
                Slot::CellPin(_) | Slot::TriEn(_) | Slot::TriData(_) => true,
                Slot::InstPin(_) | Slot::PortDriver(_) => h.is_none(),
                _ => false,
            };
            if root {
                valid &= mark(self.read(s), &mut live, &mut stack);
            }
        }
        if let Some(h) = &h {
            // The pins of every instance of a kept module, by the instance lists of the callees.
            for m in kept {
                for &i in h.by_callee.get(m.index()).map_or(&[][..], Vec::as_slice) {
                    let [start, count] = *self.insts.pins.get(i);
                    for j in 0..count {
                        valid &= mark(*self.insts.pin_lit.get(start + j), &mut live, &mut stack);
                    }
                }
            }
        }
        if let Some(h) = &h {
            for &p in &h.top_outs {
                valid &= mark(*self.ports.driver.get(p), &mut live, &mut stack);
            }
        }
        while let Some(n) = stack.pop() {
            let fanin = *self.nodes.fanin.get(n);
            match self.nodes.kind.get(n) {
                NodeKind::Input => {
                    if let Some(h) = &h {
                        let m = *self.nodes.module.get(n) as usize;
                        let j = h
                            .port_ord
                            .get(fanin[0] as usize)
                            .copied()
                            .unwrap_or(u32::MAX);
                        for &i in h.by_callee.get(m).map_or(&[][..], Vec::as_slice) {
                            let [start, count] = *self.insts.pins.get(i);
                            if j < count {
                                valid &=
                                    mark(*self.insts.pin_lit.get(start + j), &mut live, &mut stack);
                            }
                        }
                    }
                }
                NodeKind::InstOut => {
                    if let Some(h) = &h {
                        let callee = *self.insts.callee.get(fanin[0]) as usize;
                        let port = h
                            .outs
                            .get(callee)
                            .and_then(|o| o.get(fanin[1] as usize))
                            .copied();
                        match port {
                            Some(p) => {
                                valid &= mark(*self.ports.driver.get(p), &mut live, &mut stack);
                            }
                            None => valid = false,
                        }
                    }
                }
                NodeKind::And | NodeKind::Xor => {
                    valid &= mark(fanin[0], &mut live, &mut stack);
                    valid &= mark(fanin[1], &mut live, &mut stack);
                }
                NodeKind::Dff | NodeKind::Latch | NodeKind::ClockGate => {
                    let row = fanin[0];
                    let [c0, c1] = *self.seqs.ctrl.get(row);
                    for v in [
                        c0,
                        c1,
                        *self.seqs.data.get(row),
                        *self.seqs.async_.get(row),
                        *self.seqs.sync.get(row),
                    ] {
                        valid &= mark(v, &mut live, &mut stack);
                    }
                }
                _ => {}
            }
        }
        if !valid {
            return Err(bit0101(
                "a live row holds a literal of a node that does not exist".to_owned(),
            ));
        }
        Ok((0..self.nodes.alive.len())
            .filter(|&i| {
                *self.nodes.alive.get(i)
                    && !live[i as usize]
                    && matches!(
                        self.nodes.kind.get(i),
                        NodeKind::And
                            | NodeKind::Xor
                            | NodeKind::Dff
                            | NodeKind::Latch
                            | NodeKind::ClockGate
                    )
            })
            .map(NodeId::new)
            .collect())
    }

    /// The tables of the hierarchy walk: the ordinal of each port among the ports of its
    /// direction, the output ports of each module in order, the live instances of each callee,
    /// and the output port bits of the top modules. Sized by the ports, modules and instances.
    fn hier_index(&self, extra_tops: &[BModuleId]) -> Hier {
        let n_mod = self.modules.alive.len() as usize;
        let mut by_callee: Vec<Vec<u32>> = vec![Vec::new(); n_mod];
        for i in 0..self.insts.alive.len() {
            if *self.insts.alive.get(i)
                && let Some(v) = by_callee.get_mut(*self.insts.callee.get(i) as usize)
            {
                v.push(i);
            }
        }
        let mut port_ord = vec![u32::MAX; self.ports.dir.len() as usize];
        let mut outs: Vec<Vec<u32>> = vec![Vec::new(); n_mod];
        let mut top_outs = Vec::new();
        let mut extra = vec![false; n_mod];
        for m in extra_tops {
            if let Some(e) = extra.get_mut(m.index()) {
                *e = true;
            }
        }
        for m in self.modules() {
            let top = by_callee[m.index()].is_empty() || extra[m.index()];
            let (mut n_in, mut n_out) = (0u32, 0u32);
            for p in self.ports_of(m) {
                let i = p.raw();
                match *self.ports.dir.get(i) {
                    BitPortDir::In => {
                        port_ord[i as usize] = n_in;
                        n_in += 1;
                    }
                    BitPortDir::Out => {
                        port_ord[i as usize] = n_out;
                        n_out += 1;
                        outs[m.index()].push(i);
                        if top {
                            top_outs.push(i);
                        }
                    }
                    BitPortDir::TriOut | BitPortDir::Inout => {}
                }
            }
        }
        Hier {
            port_ord,
            outs,
            by_callee,
            top_outs,
        }
    }

    /// Marks a set of `and`, `xor`, `dff`, `latch` and `clock_gate` nodes dead together, in one
    /// pass over the live rows. The rows of the set do not count as users of each other, so a
    /// register that only feeds itself or another register of the set (a cycle of registers
    /// included) can be removed, which [`BitIr::kill_node`] one at a time cannot do.
    ///
    /// Nothing is changed when an error is returned.
    ///
    /// # Errors
    /// `DB0002` for a missing node, `DB0001` for a dead one, `BIT0003` for node 0, `BIT0004`
    /// for a node listed twice, `BIT0005` for an `input`, `cell_out` or `inst_out` node,
    /// `BIT0001` when a live row outside the set still reads a node of the set, `BIT0101` when
    /// a live row holds a literal of a node that does not exist.
    pub fn kill_nodes(&mut self, nodes: &[NodeId]) -> Result<(), Diagnostic> {
        let mut in_set = vec![false; self.nodes.alive.len() as usize];
        for &node in nodes {
            if node.raw() >= self.nodes.alive.len() {
                return Err(Diagnostic::new(DB0002, format!("{node} is out of range")));
            }
            if node.raw() == 0 {
                return Err(Diagnostic::new(
                    BIT0003,
                    "node 0 is the constant and cannot be removed",
                ));
            }
            self.check_node(node)?;
            if !matches!(
                self.nodes.kind.get(node.raw()),
                NodeKind::And
                    | NodeKind::Xor
                    | NodeKind::Dff
                    | NodeKind::Latch
                    | NodeKind::ClockGate
            ) {
                return Err(Diagnostic::new(
                    BIT0005,
                    format!("{node} is not an and, xor or sequential node and cannot be removed"),
                ));
            }
            if std::mem::replace(&mut in_set[node.raw() as usize], true) {
                return Err(Diagnostic::new(BIT0004, format!("{node} is listed twice")));
            }
        }
        let owned = |s: Slot| match s {
            Slot::Fanin(i, _) => in_set[i as usize],
            Slot::SeqCtrl(i, _) | Slot::SeqData(i) | Slot::SeqAsync(i) | Slot::SeqSync(i) => in_set
                .get(*self.seqs.node.get(i) as usize)
                .copied()
                .unwrap_or(false),
            _ => false,
        };
        for s in self.slots() {
            let v = self.read(s);
            if v == NONE {
                continue;
            }
            let Some(&hit) = in_set.get((v >> 1) as usize) else {
                return Err(bit0101(
                    "a live row holds a literal of a node that does not exist".to_owned(),
                ));
            };
            if hit && !owned(s) {
                return Err(Diagnostic::new(
                    BIT0001,
                    format!("{} still has users", NodeId::new(v >> 1)),
                ));
            }
        }
        for &node in nodes {
            self.nodes.alive.set(node.raw(), false);
        }
        Ok(())
    }

    /// The live output nodes of a defining row, in ID order.
    fn outputs_of(&self, kind: NodeKind, row: u32) -> Vec<u32> {
        (0..self.nodes.alive.len())
            .filter(|&i| {
                *self.nodes.alive.get(i)
                    && *self.nodes.kind.get(i) == kind
                    && self.nodes.fanin.get(i)[0] == row
            })
            .collect()
    }

    /// Kills the output nodes `outs` of the row `owner` when no live slot outside the row
    /// reads one of them.
    fn kill_outputs(&mut self, owner: Owner, what: &str, outs: &[u32]) -> Result<(), Diagnostic> {
        let used = self.slots().any(|s| {
            let v = self.read(s);
            v != NONE && outs.binary_search(&(v >> 1)).is_ok() && !self.owns(owner, s)
        });
        if used {
            return Err(Diagnostic::new(
                BIT0001,
                format!("an output of {what} still has users"),
            ));
        }
        for &n in outs {
            self.nodes.alive.set(n, false);
        }
        Ok(())
    }

    /// Marks a cell node and its output nodes dead.
    ///
    /// # Errors
    /// `DB0002` for a missing cell, `DB0001` for a dead one, `BIT0001` when a live row outside
    /// the cell still reads one of its outputs.
    pub fn kill_cell(&mut self, cell: CellId) -> Result<(), Diagnostic> {
        if cell.raw() >= self.cells.alive.len() {
            return Err(Diagnostic::new(DB0002, format!("{cell} is out of range")));
        }
        if !*self.cells.alive.get(cell.raw()) {
            return Err(Diagnostic::new(DB0001, format!("{cell} is deleted")));
        }
        self.check_not_on_wire(Owner::Cell(cell.raw()), &cell.to_string())?;
        let outs = self.outputs_of(NodeKind::CellOut, cell.raw());
        self.kill_outputs(Owner::Cell(cell.raw()), &cell.to_string(), &outs)?;
        self.cells.alive.set(cell.raw(), false);
        Ok(())
    }

    /// Marks an instance and its output nodes dead.
    ///
    /// # Errors
    /// `DB0002` for a missing instance, `DB0001` for a dead one, `BIT0001` when a live row
    /// outside the instance still reads one of its outputs.
    pub fn kill_inst(&mut self, inst: BInstId) -> Result<(), Diagnostic> {
        if inst.raw() >= self.insts.alive.len() {
            return Err(Diagnostic::new(DB0002, format!("{inst} is out of range")));
        }
        if !*self.insts.alive.get(inst.raw()) {
            return Err(Diagnostic::new(DB0001, format!("{inst} is deleted")));
        }
        self.check_not_on_wire(Owner::Inst(inst.raw()), &inst.to_string())?;
        let outs = self.outputs_of(NodeKind::InstOut, inst.raw());
        self.kill_outputs(Owner::Inst(inst.raw()), &inst.to_string(), &outs)?;
        self.insts.alive.set(inst.raw(), false);
        let callee = *self.insts.callee.get(inst.raw()) as usize;
        if let Some(c) = self.ports_mut(callee) {
            c[3] = c[3].saturating_sub(1);
        }
        Ok(())
    }

    /// Points the live instance `inst` at `callee` and moves the count of live instances of the
    /// two modules. The caller guarantees that `callee` has the same ports as the old callee.
    pub(crate) fn retarget_inst(&mut self, inst: u32, callee: BModuleId) {
        let old = *self.insts.callee.get(inst) as usize;
        if old == callee.index() {
            return;
        }
        self.insts.callee.set(inst, callee.raw());
        if let Some(c) = self.ports_mut(old) {
            c[3] = c[3].saturating_sub(1);
        }
        if let Some(c) = self.ports_mut(callee.index()) {
            c[3] += 1;
        }
    }

    /// Marks module `m` dead with every live node, cell, instance and tri-state node it owns.
    /// The instances give up their count on their callees. Ports and wires have no live flag
    /// and stay. Nothing outside `m` may read a row of `m` (the caller has retargeted the
    /// instances of `m` first).
    pub(crate) fn retire_module(&mut self, m: BModuleId) {
        let Some(rows) = self.rows.get(m.index()).cloned() else {
            return;
        };
        for &i in &rows.insts {
            if *self.insts.alive.get(i) {
                self.insts.alive.set(i, false);
                let callee = *self.insts.callee.get(i) as usize;
                if let Some(c) = self.ports_mut(callee) {
                    c[3] = c[3].saturating_sub(1);
                }
            }
        }
        for &i in &rows.nodes {
            self.nodes.alive.set(i, false);
        }
        for &i in &rows.cells {
            self.cells.alive.set(i, false);
        }
        for &i in &rows.tris {
            self.tris.alive.set(i, false);
        }
        let keys: Vec<(u32, u32)> = self
            .arith
            .range((m.raw(), 0)..=(m.raw(), u32::MAX))
            .map(|(k, _)| *k)
            .collect();
        for k in keys {
            Arc::make_mut(&mut self.arith).remove(&k);
        }
        self.modules.alive.set(m.raw(), false);
    }

    /// A cell or instance that is on a wire is not removed: the wire would lose a member
    /// without a word.
    fn check_not_on_wire(&self, owner: Owner, what: &str) -> Result<(), Diagnostic> {
        match self.wire_of_row(owner) {
            Some(w) => Err(Diagnostic::new(
                BIT0006,
                format!("{what} is a member of the wire {w:?} and cannot be removed"),
            )),
            None => Ok(()),
        }
    }

    fn plan_retag<'a>(
        &self,
        regions: &'a [DpRegionId],
        to: Option<DpRegionId>,
    ) -> BitRetagPlan<'a> {
        let lookup = sc_db::DpRegionLookup::new(regions);
        let mut hits = vec![false; regions.len()];
        if regions.is_empty() {
            return BitRetagPlan {
                lookup,
                hits,
                arith_removed: 0,
                node_edits: Vec::new(),
                cell_edits: Vec::new(),
            };
        }
        let mut arith_removed = 0u32;
        for &(_, r) in self.arith.keys() {
            if let Some(idx) = lookup.find(r) {
                hits[idx] = true;
                arith_removed = arith_removed.saturating_add(1);
            }
        }
        let node_edits = lookup.scan_column(&self.nodes.dp_region, to, &mut hits);
        let cell_edits = lookup.scan_column(&self.cells.dp_region, to, &mut hits);
        BitRetagPlan {
            lookup,
            hits,
            arith_removed,
            node_edits,
            cell_edits,
        }
    }

    fn apply_retag(&mut self, plan: &BitRetagPlan<'_>) -> u32 {
        // The roles of a dissolved or merged region go with it: the region it was is gone.
        if plan.arith_removed > 0 {
            Arc::make_mut(&mut self.arith).retain(|(_, r), _| plan.lookup.find(*r).is_none());
        }
        if !plan.node_edits.is_empty() {
            self.nodes.dp_region.set_sorted(&plan.node_edits);
        }
        if !plan.cell_edits.is_empty() {
            self.cells.dp_region.set_sorted(&plan.cell_edits);
        }
        let rows = u32::try_from(plan.node_edits.len() + plan.cell_edits.len()).unwrap_or(u32::MAX);
        plan.arith_removed.saturating_add(rows)
    }

    fn retag_rows(&mut self, from: DpRegionId, to: Option<DpRegionId>) -> u32 {
        let regions = [from];
        let plan = self.plan_retag(&regions, to);
        self.apply_retag(&plan)
    }

    /// Clears every datapath region tag in `regions` in one pass over the IR, returning the
    /// updated IR when anything changed and a flag per region telling whether it appeared here.
    pub(crate) fn clear_dp_regions_batch(
        &self,
        regions: &[DpRegionId],
    ) -> (Option<BitIr>, Vec<bool>) {
        let plan = self.plan_retag(regions, None);
        if !plan.changed() {
            return (None, plan.hits);
        }
        let mut out = self.clone();
        out.apply_retag(&plan);
        (Some(out), plan.hits)
    }

    /// Whether a node or cell carries the tag `r`.
    pub(crate) fn has_dp_region(&self, r: DpRegionId) -> bool {
        self.nodes.dp_region.iter().any(|t| *t == Some(r))
            || self.cells.dp_region.iter().any(|t| *t == Some(r))
            || self.arith.keys().any(|(_, g)| *g == r.raw())
    }

    /// The boundary literals of the arithmetic region `r` in module `m`, sorted by role;
    /// empty when the region has none there.
    #[must_use]
    pub fn arith_ports(&self, m: BModuleId, r: DpRegionId) -> &[(Role, Lit)] {
        self.arith
            .get(&(m.raw(), r.raw()))
            .map_or(&[], Vec::as_slice)
    }

    /// Sets the boundary literals of the arithmetic region `r` in module `m` (sorted here).
    /// An empty list removes them.
    pub fn set_arith_ports(&mut self, m: BModuleId, r: DpRegionId, mut ports: Vec<(Role, Lit)>) {
        ports.sort_unstable();
        if ports.is_empty() {
            if self.arith.contains_key(&(m.raw(), r.raw())) {
                Arc::make_mut(&mut self.arith).remove(&(m.raw(), r.raw()));
            }
        } else {
            Arc::make_mut(&mut self.arith).insert((m.raw(), r.raw()), ports);
        }
    }

    /// The arithmetic regions of module `m` with boundary literals, as (region, ports),
    /// ascending; the cost follows the regions of the module.
    pub fn arith_regions_of(
        &self,
        m: BModuleId,
    ) -> impl Iterator<Item = (DpRegionId, &[(Role, Lit)])> {
        self.arith
            .range((m.raw(), 0)..=(m.raw(), u32::MAX))
            .map(|(&(_, r), p)| (DpRegionId::new(r), p.as_slice()))
    }

    /// The arithmetic regions with boundary literals, as (module, region, ports), ascending.
    pub fn arith_regions(&self) -> impl Iterator<Item = (BModuleId, DpRegionId, &[(Role, Lit)])> {
        self.arith
            .iter()
            .map(|(&(m, r), p)| (BModuleId::new(m), DpRegionId::new(r), p.as_slice()))
    }

    /// Removes the tag `r` from every node and cell (live or dead) that has it, and returns
    /// how many rows changed. This and [`BitIr::merge_dp_region`] are the only edits that
    /// change a tag.
    pub fn clear_dp_region(&mut self, r: DpRegionId) -> u32 {
        self.retag_rows(r, None)
    }

    /// Changes the tag `from` to `into` on every node and cell (live or dead) that has it,
    /// and returns how many rows changed. Does nothing when the two are the same.
    pub fn merge_dp_region(&mut self, into: DpRegionId, from: DpRegionId) -> u32 {
        if into == from {
            return 0;
        }
        self.retag_rows(from, Some(into))
    }

    /// Whether `other` holds the same tables and strings.
    ///
    /// This is stricter than the Word IR comparison: it compares every row, live or dead,
    /// because a checkpoint stores dead rows, so equal values write the same bytes.
    #[must_use]
    pub fn content_eq(&self, other: &BitIr) -> bool {
        let (a, b) = (self, other);
        same(&a.modules.alive, &b.modules.alive)
            && same(&a.modules.name, &b.modules.name)
            && same(&a.modules.scopes, &b.modules.scopes)
            && same(&a.nodes.origin, &b.nodes.origin)
            && same(&a.cells.origin, &b.cells.origin)
            && same(&a.insts.origin, &b.insts.origin)
            && same(&a.nodes.alive, &b.nodes.alive)
            && same(&a.nodes.fanin, &b.nodes.fanin)
            && same(&a.nodes.kind, &b.nodes.kind)
            && same(&a.nodes.module, &b.nodes.module)
            && same(&a.nodes.dp_region, &b.nodes.dp_region)
            && same(&a.ports.bit, &b.ports.bit)
            && same(&a.ports.dir, &b.ports.dir)
            && same(&a.ports.driver, &b.ports.driver)
            && same(&a.ports.module, &b.ports.module)
            && same(&a.ports.name, &b.ports.name)
            && same(&a.ports.vector, &b.ports.vector)
            && same(&a.seqs.async_, &b.seqs.async_)
            && same(&a.seqs.ctrl, &b.seqs.ctrl)
            && same(&a.seqs.data, &b.seqs.data)
            && same(&a.seqs.flags, &b.seqs.flags)
            && same(&a.seqs.kind, &b.seqs.kind)
            && same(&a.seqs.name, &b.seqs.name)
            && same(&a.seqs.node, &b.seqs.node)
            && same(&a.seqs.sync, &b.seqs.sync)
            && same(&a.cells.alive, &b.cells.alive)
            && same(&a.cells.kind, &b.cells.kind)
            && same(&a.cells.libcell, &b.cells.libcell)
            && same(&a.cells.module, &b.cells.module)
            && same(&a.cells.n_out, &b.cells.n_out)
            && same(&a.cells.name, &b.cells.name)
            && same(&a.cells.master_pin, &b.cells.master_pin)
            && same(&a.cells.pins, &b.cells.pins)
            && same(&a.cells.dp_region, &b.cells.dp_region)
            && same(&a.cells.pin_lit, &b.cells.pin_lit)
            && same(&a.insts.alive, &b.insts.alive)
            && same(&a.insts.callee, &b.insts.callee)
            && same(&a.insts.module, &b.insts.module)
            && same(&a.insts.name, &b.insts.name)
            && same(&a.insts.pins, &b.insts.pins)
            && same(&a.insts.pin_lit, &b.insts.pin_lit)
            && same(&a.tris.alive, &b.tris.alive)
            && same(&a.tris.cell, &b.tris.cell)
            && same(&a.tris.data, &b.tris.data)
            && same(&a.tris.en, &b.tris.en)
            && same(&a.tris.module, &b.tris.module)
            && same(&a.wires.module, &b.wires.module)
            && same(&a.wires.name, &b.wires.name)
            && same(&a.wires.members, &b.wires.members)
            && same(&a.wires.kind, &b.wires.kind)
            && same(&a.wires.a, &b.wires.a)
            && same(&a.wires.b, &b.wires.b)
            && same(&a.strings, &b.strings)
            && same(&a.scope_rows.module, &b.scope_rows.module)
            && same(&a.scope_rows.parent, &b.scope_rows.parent)
            && same(&a.scope_rows.name, &b.scope_rows.name)
            && same(&a.scope_rows.inst_module, &b.scope_rows.inst_module)
            && a.arith == b.arith
            && a.pin_cells == b.pin_cells
    }
}

// ---- origin ----

impl BitIr {
    /// The number of scopes the origins of module `m` index: at least 1, and 1 for a module
    /// that was built without a scope tree. Scope 0 is the module itself.
    #[must_use]
    pub fn module_scopes(&self, m: BModuleId) -> u32 {
        if m.raw() < self.modules.scopes.len() {
            *self.modules.scopes.get(m.raw())
        } else {
            1
        }
    }

    /// The scope node `n` comes from. An output of a cell or instance has the origin of its
    /// row, a sequential element that of its output node. 0 for a node that does not exist.
    #[must_use]
    pub fn node_origin(&self, n: NodeId) -> u32 {
        let i = n.raw();
        if i >= self.nodes.origin.len() {
            return 0;
        }
        let row = self.nodes.fanin.get(i)[0];
        match *self.nodes.kind.get(i) {
            NodeKind::CellOut if row < self.cells.origin.len() => *self.cells.origin.get(row),
            NodeKind::InstOut if row < self.insts.origin.len() => *self.insts.origin.get(row),
            _ => *self.nodes.origin.get(i),
        }
    }

    /// The scope cell `c` comes from; its output nodes have the same origin.
    #[must_use]
    pub fn cell_origin(&self, c: CellId) -> u32 {
        if c.raw() < self.cells.origin.len() {
            *self.cells.origin.get(c.raw())
        } else {
            0
        }
    }

    /// The scope instance `i` comes from; its output nodes have the same origin.
    #[must_use]
    pub fn inst_origin(&self, i: BInstId) -> u32 {
        if i.raw() < self.insts.origin.len() {
            *self.insts.origin.get(i.raw())
        } else {
            0
        }
    }

    /// The scope tree of module `m` as the parent scope of each scope (`u32::MAX` for scope 0)
    /// and the instance name of each scope, or none when the module has no tree (its scopes
    /// then hang on scope 0).
    #[must_use]
    pub fn scope_tree(&self, m: BModuleId) -> Option<(Vec<u32>, Vec<BStrId>)> {
        let t = &self.scope_rows;
        let (mut parents, mut names) = (Vec::new(), Vec::new());
        for i in 0..t.module.len() {
            if *t.module.get(i) == m.raw() {
                parents.push(*t.parent.get(i));
                names.push(BStrId::new(*t.name.get(i)));
            }
        }
        (!parents.is_empty()).then_some((parents, names))
    }

    /// The scope tree of module `m` as the one [`ScopeTree`] of the platform: scope 0 is the
    /// module itself (kept), every other scope is dissolved, because the inline left no border
    /// of it. The module of a scope the tree did not name is empty. `None` when the module has
    /// no tree or a name of it is no path segment.
    #[must_use]
    pub fn scope_table(&self, m: BModuleId) -> Option<ScopeTree> {
        let (parents, names) = self.scope_tree(m)?;
        let modules = self.scope_modules(m);
        let rows = parents
            .iter()
            .zip(&names)
            .enumerate()
            .map(|(k, (&parent, &name))| {
                let module = match modules.get(k).copied().flatten() {
                    Some(s) => self.str(s).to_owned(),
                    None if k == 0 => self.module_name(m).to_owned(),
                    None => String::new(),
                };
                ScopeRow {
                    parent,
                    name: if k == 0 {
                        String::new()
                    } else {
                        self.str(name).to_owned()
                    },
                    module,
                    state: if k == 0 {
                        ScopeState::Kept
                    } else {
                        ScopeState::Dissolved
                    },
                }
            })
            .collect();
        ScopeTree::new(rows).ok()
    }

    /// Gives module `m` a scope tree: `parents[k]` is the parent of scope `k` (a smaller
    /// scope, `u32::MAX` for scope 0) and `names[k]` its instance name. There is one entry for
    /// each scope of the module.
    ///
    /// # Errors
    /// `DB0001` or `DB0002` for a dead or missing module, `BIT0115` when the module has a tree
    /// already, the lengths are not the scope count, or a parent is not a smaller scope.
    pub fn set_scope_tree(
        &mut self,
        m: BModuleId,
        parents: &[u32],
        names: &[&str],
    ) -> Result<(), Diagnostic> {
        self.check_module(m)?;
        let bad = |what: &str| Err(Diagnostic::new(BIT0115, format!("{m}: {what}")));
        if self.scope_tree(m).is_some() {
            return bad("the module has a scope tree already");
        }
        if parents.len() != names.len() || parents.len() != self.module_scopes(m) as usize {
            return bad("the scope tree does not have one entry for each scope");
        }
        let ok = parents
            .iter()
            .enumerate()
            .all(|(k, &p)| (k == 0 && p == NONE) || (k > 0 && (p as usize) < k));
        if !ok {
            return bad("a scope does not have a smaller scope as its parent");
        }
        for (&p, name) in parents.iter().zip(names) {
            let n = self.intern(name);
            self.scope_rows.module.push(m.raw());
            self.scope_rows.parent.push(p);
            self.scope_rows.name.push(n);
            self.scope_rows.inst_module.push(NONE);
        }
        Ok(())
    }

    /// Names the module each scope of module `m` was an instance of (`None` for none, stored as
    /// the string sentinel), one entry for each scope of its tree.
    ///
    /// # Errors
    /// `DB0001` or `DB0002` for a dead or missing module, `BIT0115` when the module has no
    /// tree or the list is not one entry for each scope.
    pub fn set_scope_modules(
        &mut self,
        m: BModuleId,
        modules: &[Option<&str>],
    ) -> Result<(), Diagnostic> {
        self.check_module(m)?;
        let rows: Vec<u32> = (0..self.scope_rows.module.len())
            .filter(|&i| *self.scope_rows.module.get(i) == m.raw())
            .collect();
        if rows.is_empty() || rows.len() != modules.len() {
            return Err(Diagnostic::new(
                BIT0115,
                format!("{m}: the module names do not match the scope tree"),
            ));
        }
        for (&row, name) in rows.iter().zip(modules) {
            let n = name.map_or(NONE, |name| self.intern(name));
            self.scope_rows.inst_module.set(row, n);
        }
        Ok(())
    }

    /// The module each scope of module `m` was an instance of, in scope order: `None` for a
    /// scope whose tree did not say, and an empty list when the module has no tree.
    #[must_use]
    pub fn scope_modules(&self, m: BModuleId) -> Vec<Option<BStrId>> {
        let t = &self.scope_rows;
        (0..t.module.len())
            .filter(|&i| *t.module.get(i) == m.raw())
            .map(|i| {
                let v = *t.inst_module.get(i);
                (v != NONE).then(|| BStrId::new(v))
            })
            .collect()
    }

    /// Sets the scope count of module `m`.
    ///
    /// # Errors
    /// `DB0001` or `DB0002` for a dead or missing module, `BIT0115` for a count of 0 or one
    /// that leaves an origin of a row of the module (live or dead) out of range.
    pub fn set_module_scopes(&mut self, m: BModuleId, scopes: u32) -> Result<(), Diagnostic> {
        self.check_module(m)?;
        let rows = self.rows_of(m);
        let used = rows
            .nodes
            .iter()
            .map(|&n| *self.nodes.origin.get(n))
            .chain(rows.cells.iter().map(|&c| *self.cells.origin.get(c)))
            .chain(rows.insts.iter().map(|&i| *self.insts.origin.get(i)))
            .max()
            .unwrap_or(0);
        if scopes == 0 || used >= scopes {
            return Err(Diagnostic::new(
                BIT0115,
                format!("{m} cannot have {scopes} scopes: a row has origin {used}"),
            ));
        }
        self.modules.scopes.set(m.raw(), scopes);
        Ok(())
    }

    fn check_origin(&self, module: u32, origin: u32) -> Result<(), Diagnostic> {
        let scopes = self.module_scopes(BModuleId::new(module));
        if origin < scopes {
            Ok(())
        } else {
            Err(Diagnostic::new(
                BIT0115,
                format!("origin {origin} is not a scope of module {module} ({scopes} scopes)"),
            ))
        }
    }

    /// Sets the scope of node `n`. For an output of a cell or instance it sets the scope of
    /// the row, so of all its outputs. A sequential element has the scope of its node.
    ///
    /// # Errors
    /// `DB0001` or `DB0002` for a dead or missing node, `BIT0115` for an origin that is not a scope of the module of the node.
    pub fn set_node_origin(&mut self, n: NodeId, origin: u32) -> Result<(), Diagnostic> {
        self.check_node(n)?;
        let module = *self.nodes.module.get(n.raw());
        self.check_origin(module, origin)?;
        let row = self.nodes.fanin.get(n.raw())[0];
        match *self.nodes.kind.get(n.raw()) {
            NodeKind::CellOut => self.cells.origin.set(row, origin),
            NodeKind::InstOut => self.insts.origin.set(row, origin),
            _ => self.nodes.origin.set(n.raw(), origin),
        }
        Ok(())
    }

    /// Sets the scope of cell `c` and so of its output nodes.
    ///
    /// # Errors
    /// `BIT0101` for a cell that does not exist, `BIT0115` for an origin that is not a scope
    /// of the module of the cell.
    pub fn set_cell_origin(&mut self, c: CellId, origin: u32) -> Result<(), Diagnostic> {
        if c.raw() >= self.cells.alive.len() {
            return Err(bit0101(format!("{c} does not exist")));
        }
        self.check_origin(*self.cells.module.get(c.raw()), origin)?;
        self.cells.origin.set(c.raw(), origin);
        Ok(())
    }

    /// Sets the scope of instance `i` and so of its output nodes.
    ///
    /// # Errors
    /// `BIT0101` for an instance that does not exist, `BIT0115` for an origin that is not a
    /// scope of the module of the instance.
    pub fn set_inst_origin(&mut self, i: BInstId, origin: u32) -> Result<(), Diagnostic> {
        if i.raw() >= self.insts.alive.len() {
            return Err(bit0101(format!("{i} does not exist")));
        }
        self.check_origin(*self.insts.module.get(i.raw()), origin)?;
        self.insts.origin.set(i.raw(), origin);
        Ok(())
    }

    /// Sets the origin of the rows added since `from`, as the text reader needs it.
    pub(crate) fn raw_origin_since(&mut self, from: BitMark, origin: u32) {
        for i in from.nodes..self.nodes.origin.len() {
            if !matches!(
                *self.nodes.kind.get(i),
                NodeKind::CellOut | NodeKind::InstOut
            ) {
                self.nodes.origin.set(i, origin);
            }
        }
        for i in from.cells..self.cells.origin.len() {
            self.cells.origin.set(i, origin);
        }
        for i in from.insts..self.insts.origin.len() {
            self.insts.origin.set(i, origin);
        }
    }

    /// Sets the scope count of the last module without a check, as the text reader needs it.
    pub(crate) fn raw_scopes(&mut self, m: BModuleId, scopes: u32) {
        if m.raw() < self.modules.scopes.len() {
            self.modules.scopes.set(m.raw(), scopes);
        }
    }
}

// ---- wires ----

impl BitIr {
    /// Adds an `inout` port bit to a module. An `inout` port bit is not a node, has no value
    /// and is no input or output: only the wires of the module name it (see
    /// [`BitPortDir::Inout`]).
    ///
    /// # Errors
    /// `DB0001` or `DB0002` for a dead or missing module, `BIT0104` when `bit` is not above the
    /// last bit of `name`.
    pub fn add_inout(&mut self, m: BModuleId, name: &str, bit: u32) -> Result<BPortId, Diagnostic> {
        self.check_module(m)?;
        self.check_port_bit(m, name, bit, BitPortDir::Inout)?;
        Ok(self.push_port(m, name, bit, BitPortDir::Inout, NONE))
    }

    /// Adds a wire to a module and returns its index among the wires of the module. Only the
    /// references are checked here; the rest is for the verifier.
    ///
    /// # Errors
    /// `DB0001` or `DB0002` for a dead or missing module, `BIT0116` when a member names a
    /// port, cell, instance or node that is not a live one of this module (or an `inout` port
    /// of the callee), a cell pin that is not a master pin, or a load that is not an input of
    /// its cell.
    pub fn add_wire(
        &mut self,
        m: BModuleId,
        name: &str,
        members: &[WireMember],
    ) -> Result<u32, Diagnostic> {
        self.add_wire_with(m, name, members, true)
    }

    /// [`add_wire`](Self::add_wire) for a body that is built apart from the modules its instances
    /// call (the part of a flat copy): the `inout` port of the callee of an instance pin is a row
    /// of the Bit IR the part is spliced into, so it is not checked here; the verifier checks it
    /// (`BIT0116`) after the splice.
    ///
    /// # Errors
    /// As [`add_wire`](Self::add_wire), except for the port of an instance pin.
    pub(crate) fn add_wire_apart(
        &mut self,
        m: BModuleId,
        name: &str,
        members: &[WireMember],
    ) -> Result<u32, Diagnostic> {
        self.add_wire_with(m, name, members, false)
    }

    fn add_wire_with(
        &mut self,
        m: BModuleId,
        name: &str,
        members: &[WireMember],
        callee_ports: bool,
    ) -> Result<u32, Diagnostic> {
        self.check_module(m)?;
        for mem in members {
            self.check_member(m, *mem, callee_ports)?;
        }
        let name = self.intern(name);
        let start = self.wires.kind.len();
        for mem in members {
            let (kind, a, b) = member_row(*mem);
            self.wires.kind.push(kind);
            self.wires.a.push(a);
            self.wires.b.push(b);
        }
        let count = u32::try_from(members.len()).unwrap_or(u32::MAX);
        let row = self.wires.module.push(m.raw());
        self.wires.name.push(name);
        self.wires.members.push([start, count]);
        let owners = self.wire_owner_keys(row);
        let r = Arc::make_mut(&mut Arc::make_mut(&mut self.rows)[m.index()]);
        r.wires.push(row);
        for k in owners {
            r.wire_owners.entry(k).or_insert(row);
        }
        Ok(u32::try_from(r.wires.len() - 1).unwrap_or(0))
    }

    fn check_member(
        &self,
        m: BModuleId,
        mem: WireMember,
        callee_ports: bool,
    ) -> Result<(), Diagnostic> {
        let bad = |what: String| Diagnostic::new(BIT0116, what);
        let live_cell = |c: CellId| {
            c.raw() < self.cells.alive.len()
                && *self.cells.alive.get(c.raw())
                && *self.cells.module.get(c.raw()) == m.raw()
        };
        match mem {
            WireMember::Port(p) => {
                let ok = p.raw() < self.ports.dir.len()
                    && *self.ports.module.get(p.raw()) == m.raw()
                    && *self.ports.dir.get(p.raw()) == BitPortDir::Inout;
                if !ok {
                    return Err(bad(format!("{p} is not an inout port of {m}")));
                }
            }
            WireMember::CellPin { cell, pin } => {
                if !live_cell(cell) || *self.cells.kind.get(cell.raw()) != CellKind::Fixed {
                    return Err(bad(format!("{cell} is not a live fixed cell of {m}")));
                }
                let (ins, outs) = self.cell_master_pins(cell);
                if ins.contains(&pin) || outs.contains(&pin) {
                    return Err(bad(format!(
                        "pin {pin} of {cell} is an input or output pin, not an inout pin"
                    )));
                }
            }
            WireMember::InstPin { inst, port } => {
                let live = inst.raw() < self.insts.alive.len()
                    && *self.insts.alive.get(inst.raw())
                    && *self.insts.module.get(inst.raw()) == m.raw();
                if !live {
                    return Err(bad(format!("{inst} is not a live instance of {m}")));
                }
                let callee = *self.insts.callee.get(inst.raw());
                let ok = !callee_ports
                    || port.raw() < self.ports.dir.len()
                        && *self.ports.module.get(port.raw()) == callee
                        && *self.ports.dir.get(port.raw()) == BitPortDir::Inout;
                if !ok {
                    return Err(bad(format!(
                        "{port} is not an inout port of the callee of {inst}"
                    )));
                }
            }
            WireMember::Drive(n) => {
                let ok = n.raw() < self.nodes.alive.len()
                    && *self.nodes.alive.get(n.raw())
                    && *self.nodes.module.get(n.raw()) == m.raw()
                    && matches!(
                        self.nodes.kind.get(n.raw()),
                        NodeKind::CellOut | NodeKind::InstOut
                    );
                if !ok {
                    return Err(bad(format!(
                        "{n} is not a live output of a cell or instance of {m}"
                    )));
                }
            }
            WireMember::Load { cell, input } => {
                if !live_cell(cell) || *self.cells.kind.get(cell.raw()) != CellKind::Fixed {
                    return Err(bad(format!("{cell} is not a live fixed cell of {m}")));
                }
                if input >= self.cells.pins.get(cell.raw())[1] {
                    return Err(bad(format!("{cell} has no input {input}")));
                }
            }
        }
        Ok(())
    }

    /// The wires of a module, in creation order. The cost follows the rows of the module.
    #[must_use]
    pub fn wires_of(&self, m: BModuleId) -> Vec<Wire<'_>> {
        self.rows_of(m)
            .wires
            .iter()
            .map(|w| {
                self.probes.rows.add(1);
                Wire {
                    name: self.str(BStrId::new(*self.wires.name.get(*w))),
                    members: self.wires.members_of(*w),
                }
            })
            .collect()
    }

    /// The cells (`0`) and instances (`1`) that wire row `row` has as members, as kind and row:
    /// a pin, a load, or the owner of a driven output.
    fn wire_owner_keys(&self, row: u32) -> Vec<(u8, u32)> {
        self.wires
            .members_of(row)
            .into_iter()
            .filter_map(|mem| match mem {
                WireMember::CellPin { cell, .. } | WireMember::Load { cell, .. } => {
                    Some((0, cell.raw()))
                }
                WireMember::InstPin { inst, .. } => Some((1, inst.raw())),
                WireMember::Drive(n) => {
                    let owner = self.nodes.fanin.get(n.raw())[0];
                    match self.nodes.kind.get(n.raw()) {
                        NodeKind::CellOut => Some((0, owner)),
                        NodeKind::InstOut => Some((1, owner)),
                        _ => None,
                    }
                }
                WireMember::Port(_) => None,
            })
            .collect()
    }

    /// The name of the wire that a cell or an instance is a member of, if it is on one. One
    /// lookup in the index of its module.
    fn wire_of_row(&self, owner: Owner) -> Option<String> {
        let (key, module) = match owner {
            Owner::Cell(c) => ((0, c), *self.cells.module.get(c)),
            Owner::Inst(i) => ((1, i), *self.insts.module.get(i)),
            _ => return None,
        };
        self.probes.rows.add(1);
        let w = self.rows.get(module as usize)?.wire_owners.get(&key)?;
        Some(self.str(BStrId::new(*self.wires.name.get(*w))).to_owned())
    }
}

/// Pre-scanned edits for clearing or retagging a slice of datapath regions in one pass.
struct BitRetagPlan<'a> {
    lookup: sc_db::DpRegionLookup<'a>,
    hits: Vec<bool>,
    arith_removed: u32,
    node_edits: Vec<(u32, Option<DpRegionId>)>,
    cell_edits: Vec<(u32, Option<DpRegionId>)>,
}

impl BitRetagPlan<'_> {
    fn changed(&self) -> bool {
        self.arith_removed > 0 || !self.node_edits.is_empty() || !self.cell_edits.is_empty()
    }
}
