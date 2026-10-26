//! The Bit IR verifier.
//!
//! The verifier reads the tables directly and never panics on a value that is out of range:
//! a value built through the builder and edits, or loaded, or written by a test.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::{Code, Diagnostic};
use sc_db::DpRegionTable;

use crate::codes::{
    BIT0101, BIT0102, BIT0103, BIT0104, BIT0105, BIT0106, BIT0107, BIT0108, BIT0109, BIT0110,
    BIT0111, BIT0112, BIT0113,
};
use crate::ids::{BInstId, BModuleId, BPortId, CellId, NONE, NodeId, SeqId, TriId};
use crate::ir::BitIr;
use crate::kind::{ASYNC_SETS, BitPortDir, CellKind, NodeKind, SYNC_SETS};

/// The diagnostics of one verification.
#[derive(Clone, Debug, Default)]
pub struct Report {
    /// The diagnostics, sorted by code, then by object ID.
    pub diags: Vec<Diagnostic>,
}

impl Report {
    /// Whether no rule is broken.
    #[must_use]
    pub fn is_ok(&self) -> bool {
        self.diags.is_empty()
    }
}

/// Checks every rule of the Bit IR: fanins, sorted operands, loops through logic, ports,
/// sequential rows, cell and instance shapes, region tags, tri-state ports and the
/// hierarchy. A region tag is checked on live nodes and cells only.
///
/// Diagnostics are sorted by code, then by the ID of the object they name. A loop through
/// logic is reported once for each node that closes one; a module in a recursive hierarchy
/// is skipped when instance summaries are used.
#[must_use]
pub fn verify(ir: &BitIr, dp_regions: &DpRegionTable) -> Report {
    let mut v = Verifier::new(ir);
    v.nodes();
    v.seq_rows();
    v.cells();
    v.insts();
    v.ports();
    v.tris();
    v.regions(dp_regions);
    v.hierarchy();
    let mut found = v.found;
    found.sort_by(|a, b| a.1.code.as_str().cmp(b.1.code.as_str()).then(a.0.cmp(&b.0)));
    Report {
        diags: found.into_iter().map(|f| f.1).collect(),
    }
}

/// For each module: what each output port reads combinationally, as sorted input indices.
type Summary = Vec<Vec<u32>>;

/// The output nodes of one defining row, as `(node, pin)` pairs in node order.
type Outs = Vec<(u32, u32)>;

enum Fault {
    Shape,
    Order,
}

/// The range of `pins` (`[start, count]`) when it lies in a column of `len` rows.
fn pin_range(pins: [u32; 2], len: u32) -> Option<std::ops::Range<u32>> {
    let end = pins[0].checked_add(pins[1])?;
    (end <= len).then_some(pins[0]..end)
}

/// The pins `outs` must be exactly `0..expected`, once each, in node order and with
/// consecutive node IDs.
fn output_fault(outs: &[(u32, u32)], expected: u32) -> Option<Fault> {
    let mut pins: Vec<u32> = outs.iter().map(|o| o.1).collect();
    pins.sort_unstable();
    if !pins.iter().copied().eq(0..expected) {
        return Some(Fault::Shape);
    }
    let first = outs.first().map_or(0, |o| o.0);
    let in_place = outs
        .iter()
        .zip(0u32..)
        .all(|(&(node, pin), k)| pin == k && node == first + k);
    (!in_place).then_some(Fault::Order)
}

struct Verifier<'a> {
    ir: &'a BitIr,
    found: Vec<(u32, Diagnostic)>,
    /// Per module row: input port count, output ports (row index) in order, tri-state port.
    ins: Vec<u32>,
    outs: Vec<Vec<u32>>,
    has_tri: Vec<bool>,
    /// Per port row: the input index of an input port.
    in_index: Vec<u32>,
}

impl<'a> Verifier<'a> {
    fn new(ir: &'a BitIr) -> Self {
        let mods = ir.modules.alive.len() as usize;
        let mut v = Verifier {
            ir,
            found: Vec::new(),
            ins: vec![0; mods],
            outs: vec![Vec::new(); mods],
            has_tri: vec![false; mods],
            in_index: vec![0; ir.ports.dir.len() as usize],
        };
        for p in 0..ir.ports.dir.len() {
            let m = *ir.ports.module.get(p) as usize;
            if m >= mods {
                continue;
            }
            match ir.ports.dir.get(p) {
                BitPortDir::In => {
                    v.in_index[p as usize] = v.ins[m];
                    v.ins[m] += 1;
                }
                BitPortDir::Out => v.outs[m].push(p),
                BitPortDir::TriOut => v.has_tri[m] = true,
            }
        }
        v
    }

    fn err(&mut self, code: Code, key: u32, what: String) {
        self.found.push((key, Diagnostic::error(code, what)));
    }

    // ---- small accessors, all total ----

    fn node_count(&self) -> u32 {
        self.ir.nodes.alive.len()
    }

    fn live(&self, n: u32) -> bool {
        n < self.node_count() && *self.ir.nodes.alive.get(n)
    }

    fn live_module(&self, m: u32) -> bool {
        m < self.ir.modules.alive.len() && *self.ir.modules.alive.get(m)
    }

    fn lit_fault(&self, module: u32, raw: u32) -> Option<String> {
        let n = raw >> 1;
        if n >= self.node_count() {
            Some(format!(
                "literal {raw} names {}, which does not exist",
                NodeId::new(n)
            ))
        } else if !*self.ir.nodes.alive.get(n) {
            Some(format!(
                "literal {raw} names {}, which is dead",
                NodeId::new(n)
            ))
        } else if n != 0 && *self.ir.nodes.module.get(n) != module {
            Some(format!(
                "literal {raw} names {}, which is in another module",
                NodeId::new(n)
            ))
        } else {
            None
        }
    }

    /// `BIT0101` when `raw` is not a valid literal of `module`; `what` names the slot.
    fn check_lit(&mut self, key: u32, module: u32, raw: u32, what: &str) {
        if let Some(f) = self.lit_fault(module, raw) {
            self.err(BIT0101, key, format!("{what}: {f}"));
        }
    }

    // ---- nodes ----

    fn nodes(&mut self) {
        let ir = self.ir;
        let n0 = *ir.nodes.fanin.get(0);
        if !*ir.nodes.alive.get(0)
            || *ir.nodes.kind.get(0) != NodeKind::Const0
            || n0 != [0, 0]
            || *ir.nodes.module.get(0) != NONE
            || ir.nodes.dp_region.get(0).is_some()
        {
            self.err(
                BIT0113,
                0,
                format!(
                    "{}: node 0 is not the live untagged constant in no module",
                    NodeId::new(0)
                ),
            );
        }
        for n in 1..self.node_count() {
            if !*ir.nodes.alive.get(n) {
                continue;
            }
            let id = NodeId::new(n);
            let kind = *ir.nodes.kind.get(n);
            let module = *ir.nodes.module.get(n);
            let f = *ir.nodes.fanin.get(n);
            if kind == NodeKind::Const0 {
                self.err(BIT0113, n, format!("{id}: only node 0 is a constant"));
            }
            if !self.live_module(module) {
                self.err(
                    BIT0113,
                    n,
                    format!("{id}: its module {module} does not exist or is dead"),
                );
            }
            match kind {
                NodeKind::And | NodeKind::Xor => {
                    for (k, raw) in f.into_iter().enumerate() {
                        self.check_lit(n, module, raw, &format!("{id} operand {k}"));
                    }
                    if f[0] > f[1] {
                        self.err(
                            BIT0102,
                            n,
                            format!("{id}: operands are not sorted by literal"),
                        );
                    }
                }
                NodeKind::Input => {
                    if f[1] != 0 {
                        self.err(BIT0102, n, format!("{id}: an input has no second value"));
                    }
                    self.input_node(n, module, f[0]);
                }
                NodeKind::Dff | NodeKind::Latch | NodeKind::ClockGate => {
                    if f[1] != 0 {
                        self.err(
                            BIT0102,
                            n,
                            format!("{id}: a sequential node has no second value"),
                        );
                    }
                    self.seq_node(n, kind, module, f[0]);
                }
                NodeKind::CellOut | NodeKind::InstOut | NodeKind::Const0 => {}
            }
        }
    }

    fn input_node(&mut self, n: u32, module: u32, port: u32) {
        let ir = self.ir;
        let ok = port < ir.ports.dir.len()
            && *ir.ports.dir.get(port) == BitPortDir::In
            && *ir.ports.module.get(port) == module
            && *ir.ports.driver.get(port) == n << 1;
        if !ok {
            self.err(
                BIT0104,
                n,
                format!("{}: the port {port} does not name it back", NodeId::new(n)),
            );
        }
    }

    fn seq_node(&mut self, n: u32, kind: NodeKind, module: u32, s: u32) {
        let ir = self.ir;
        let id = NodeId::new(n);
        if s >= ir.seqs.node.len() {
            self.err(
                BIT0105,
                n,
                format!("{id}: its sequential row {s} does not exist"),
            );
            return;
        }
        let seq = SeqId::new(s);
        if *ir.seqs.node.get(s) != n {
            self.err(BIT0105, n, format!("{id}: {seq} points at another node"));
        }
        if *ir.seqs.kind.get(s) != kind {
            self.err(
                BIT0105,
                n,
                format!("{id}: {seq} has another kind than the node"),
            );
        }
        let [c0, c1] = *ir.seqs.ctrl.get(s);
        let (data, a, sy) = (
            *ir.seqs.data.get(s),
            *ir.seqs.async_.get(s),
            *ir.seqs.sync.get(s),
        );
        let need = |v: u32, slot: &str, this: &mut Self| {
            if v == NONE {
                this.err(BIT0105, n, format!("{id}: {slot} is missing"));
            }
        };
        let none = |v: u32, slot: &str, this: &mut Self| {
            if v != NONE {
                this.err(BIT0105, n, format!("{id}: {slot} is not used by this kind"));
            }
        };
        match kind {
            NodeKind::Dff => {
                need(c0, "the clock", self);
                need(data, "the data input", self);
            }
            NodeKind::Latch => {
                need(c0, "the enable", self);
                none(c1, "the second control", self);
                need(data, "the data input", self);
                none(a, "the asynchronous control", self);
                none(sy, "the synchronous control", self);
            }
            _ => {
                need(c0, "the clock", self);
                need(c1, "the enable", self);
                need(data, "the test enable", self);
                none(a, "the asynchronous control", self);
                none(sy, "the synchronous control", self);
            }
        }
        let flags = *ir.seqs.flags.get(s);
        if flags & !(ASYNC_SETS | SYNC_SETS) != 0
            || (flags & ASYNC_SETS != 0 && a == NONE)
            || (flags & SYNC_SETS != 0 && sy == NONE)
        {
            self.err(
                BIT0105,
                n,
                format!("{id}: the flags do not match the controls"),
            );
        }
        for (v, slot) in [
            (c0, "control 0"),
            (c1, "control 1"),
            (data, "data"),
            (a, "asynchronous control"),
            (sy, "synchronous control"),
        ] {
            if v != NONE {
                self.check_lit(n, module, v, &format!("{id} {slot}"));
            }
        }
    }

    /// Every sequential row whose node is live names that node back.
    fn seq_rows(&mut self) {
        let ir = self.ir;
        for s in 0..ir.seqs.node.len() {
            let node = *ir.seqs.node.get(s);
            let seq = SeqId::new(s);
            if node >= self.node_count() {
                self.err(BIT0105, s, format!("{seq}: its node {node} does not exist"));
            } else if self.live(node) {
                let back = ir.nodes.kind.get(node).is_seq() && ir.nodes.fanin.get(node)[0] == s;
                if !back {
                    self.err(
                        BIT0105,
                        s,
                        format!("{seq}: its node {node} does not name it back"),
                    );
                }
            }
        }
    }

    // ---- cells and instances ----

    /// The live output nodes of cells and instances, per row.
    fn outputs(&self, kind: NodeKind) -> BTreeMap<u32, Outs> {
        let mut by_row: BTreeMap<u32, Outs> = BTreeMap::new();
        for n in 1..self.node_count() {
            if *self.ir.nodes.alive.get(n) && *self.ir.nodes.kind.get(n) == kind {
                let [row, pin] = *self.ir.nodes.fanin.get(n);
                by_row.entry(row).or_default().push((n, pin));
            }
        }
        by_row
    }

    fn cells(&mut self) {
        let ir = self.ir;
        let mut outs = self.outputs(NodeKind::CellOut);
        for (&row, o) in &outs {
            if row >= ir.cells.alive.len() || !*ir.cells.alive.get(row) {
                for &(n, _) in o {
                    self.err(
                        BIT0106,
                        n,
                        format!(
                            "{}: its cell {row} does not exist or is dead",
                            NodeId::new(n)
                        ),
                    );
                }
            }
        }
        for c in 0..ir.cells.alive.len() {
            if !*ir.cells.alive.get(c) {
                continue;
            }
            let id = CellId::new(c);
            let kind: CellKind = *ir.cells.kind.get(c);
            let module = *ir.cells.module.get(c);
            let pins = *ir.cells.pins.get(c);
            if pins[1] != kind.input_count() {
                self.err(
                    BIT0106,
                    c,
                    format!(
                        "{id}: {} input pins, a {kind:?} cell has {}",
                        pins[1],
                        kind.input_count()
                    ),
                );
            }
            if let Some(range) = pin_range(pins, ir.cells.pin_lit.len()) {
                for (k, i) in range.enumerate() {
                    self.check_lit(
                        c,
                        module,
                        *ir.cells.pin_lit.get(i),
                        &format!("{id} input {k}"),
                    );
                }
            } else {
                self.err(BIT0106, c, format!("{id}: its input pins are out of range"));
            }
            let o = outs.remove(&c).unwrap_or_default();
            match output_fault(&o, kind.output_count()) {
                Some(Fault::Shape) => self.err(
                    BIT0106,
                    c,
                    format!(
                        "{id}: needs exactly one live output node for each of {} pins",
                        kind.output_count()
                    ),
                ),
                Some(Fault::Order) => self.err(
                    BIT0109,
                    c,
                    format!("{id}: output nodes are not contiguous and in pin order"),
                ),
                None => {}
            }
            for (n, _) in o {
                if *ir.nodes.module.get(n) != module {
                    self.err(
                        BIT0109,
                        n,
                        format!("{}: not in the module of {id}", NodeId::new(n)),
                    );
                }
            }
        }
    }

    fn insts(&mut self) {
        let ir = self.ir;
        let mut outs = self.outputs(NodeKind::InstOut);
        for (&row, o) in &outs {
            if row >= ir.insts.alive.len() || !*ir.insts.alive.get(row) {
                for &(n, _) in o {
                    self.err(
                        BIT0107,
                        n,
                        format!(
                            "{}: its instance {row} does not exist or is dead",
                            NodeId::new(n)
                        ),
                    );
                }
            }
        }
        for i in 0..ir.insts.alive.len() {
            if !*ir.insts.alive.get(i) {
                continue;
            }
            let id = BInstId::new(i);
            let module = *ir.insts.module.get(i);
            let callee = *ir.insts.callee.get(i);
            let pins = *ir.insts.pins.get(i);
            let o = outs.remove(&i).unwrap_or_default();
            if let Some(range) = pin_range(pins, ir.insts.pin_lit.len()) {
                for (k, p) in range.enumerate() {
                    self.check_lit(
                        i,
                        module,
                        *ir.insts.pin_lit.get(p),
                        &format!("{id} input {k}"),
                    );
                }
            } else {
                self.err(BIT0107, i, format!("{id}: its input pins are out of range"));
            }
            for &(n, _) in &o {
                if *ir.nodes.module.get(n) != module {
                    self.err(
                        BIT0109,
                        n,
                        format!("{}: not in the module of {id}", NodeId::new(n)),
                    );
                }
            }
            if !self.live_module(callee) {
                self.err(
                    BIT0107,
                    i,
                    format!("{id}: its callee {callee} does not exist or is dead"),
                );
                continue;
            }
            let c = callee as usize;
            if pins[1] != self.ins[c] {
                self.err(
                    BIT0107,
                    i,
                    format!(
                        "{id}: {} inputs, {} has {} input ports",
                        pins[1],
                        BModuleId::new(callee),
                        self.ins[c]
                    ),
                );
            }
            #[allow(
                clippy::cast_possible_truncation,
                reason = "a port count is below 2^32"
            )]
            let n_out = self.outs[c].len() as u32;
            match output_fault(&o, n_out) {
                Some(Fault::Shape) => self.err(
                    BIT0107,
                    i,
                    format!("{id}: needs exactly one live output node for each of the {n_out} output ports"),
                ),
                Some(Fault::Order) => self.err(
                    BIT0109,
                    i,
                    format!("{id}: output nodes are not contiguous and in port order"),
                ),
                None => {}
            }
        }
    }

    // ---- ports and tri-state rows ----

    fn ports(&mut self) {
        let ir = self.ir;
        let mut last: BTreeMap<(u32, &str, bool), u32> = BTreeMap::new();
        for p in 0..ir.ports.dir.len() {
            let id = BPortId::new(p);
            let (module, name, dir, bit) = (
                *ir.ports.module.get(p),
                *ir.ports.name.get(p),
                *ir.ports.dir.get(p),
                *ir.ports.bit.get(p),
            );
            if !self.live_module(module) {
                self.err(
                    BIT0104,
                    p,
                    format!("{id}: its module {module} does not exist or is dead"),
                );
            }
            if name >= ir.strings.len() {
                self.err(
                    BIT0104,
                    p,
                    format!("{id}: its name {name} is not in the string pool"),
                );
                continue;
            }
            let key = (module, &**ir.strings.get(name), dir == BitPortDir::In);
            if let Some(&prev) = last.get(&key) {
                if bit == prev {
                    self.err(
                        BIT0104,
                        p,
                        format!("{id}: the bit {bit} of `{}` is a duplicate", key.1),
                    );
                } else if bit < prev {
                    self.err(
                        BIT0104,
                        p,
                        format!("{id}: the bits of `{}` are not ascending", key.1),
                    );
                }
            }
            last.insert(key, bit);
            let driver = *ir.ports.driver.get(p);
            match dir {
                BitPortDir::In => {
                    let n = driver >> 1;
                    let ok = driver & 1 == 0
                        && self.live(n)
                        && *ir.nodes.kind.get(n) == NodeKind::Input
                        && *ir.nodes.module.get(n) == module
                        && ir.nodes.fanin.get(n)[0] == p;
                    if !ok {
                        self.err(
                            BIT0104,
                            p,
                            format!("{id}: its driver is not the input node that names it"),
                        );
                    }
                }
                BitPortDir::Out => self.check_lit(p, module, driver, &format!("{id} driver")),
                BitPortDir::TriOut => {}
            }
        }
    }

    fn tris(&mut self) {
        let ir = self.ir;
        let mut refs = vec![0u32; ir.tris.alive.len() as usize];
        for p in 0..ir.ports.dir.len() {
            if *ir.ports.dir.get(p) != BitPortDir::TriOut {
                continue;
            }
            let id = BPortId::new(p);
            let t = *ir.ports.driver.get(p);
            if t >= ir.tris.alive.len() || !*ir.tris.alive.get(t) {
                self.err(
                    BIT0110,
                    p,
                    format!("{id}: its tri-state row {t} does not exist or is dead"),
                );
                continue;
            }
            refs[t as usize] += 1;
            if *ir.tris.module.get(t) != *ir.ports.module.get(p) {
                self.err(
                    BIT0110,
                    p,
                    format!("{id}: its tri-state row is in another module"),
                );
            }
        }
        for t in 0..ir.tris.alive.len() {
            if !*ir.tris.alive.get(t) {
                continue;
            }
            let id = TriId::new(t);
            if refs[t as usize] != 1 {
                self.err(
                    BIT0110,
                    t,
                    format!("{id}: {} ports name it, exactly one must", refs[t as usize]),
                );
            }
            let module = *ir.tris.module.get(t);
            self.check_lit(t, module, *ir.tris.en.get(t), &format!("{id} enable"));
            self.check_lit(t, module, *ir.tris.data.get(t), &format!("{id} data"));
        }
    }

    // ---- region tags ----

    fn regions(&mut self, table: &DpRegionTable) {
        let ir = self.ir;
        let mut owner: BTreeMap<u32, u32> = BTreeMap::new();
        let mut tags: Vec<(u32, String, Option<sc_core::id::DpRegionId>, u32)> = Vec::new();
        for n in 1..self.node_count() {
            if *ir.nodes.alive.get(n) {
                tags.push((
                    n,
                    NodeId::new(n).to_string(),
                    *ir.nodes.dp_region.get(n),
                    *ir.nodes.module.get(n),
                ));
            }
        }
        for c in 0..ir.cells.alive.len() {
            if *ir.cells.alive.get(c) {
                tags.push((
                    c,
                    CellId::new(c).to_string(),
                    *ir.cells.dp_region.get(c),
                    *ir.cells.module.get(c),
                ));
            }
        }
        for (key, what, tag, module) in tags {
            let Some(r) = tag else { continue };
            if r.raw() >= table.len() || !table.is_alive(r) {
                self.err(
                    BIT0108,
                    key,
                    format!("{what}: the region {r} does not exist or is dead"),
                );
            } else if *owner.entry(r.raw()).or_insert(module) != module {
                self.err(
                    BIT0108,
                    r.raw(),
                    format!("{r}: tags nodes of more than one module"),
                );
            }
        }
    }

    // ---- hierarchy and loops ----

    /// The valid callee of a live instance.
    fn callee_of(&self, i: u32) -> Option<u32> {
        let c = *self.ir.insts.callee.get(i);
        self.live_module(c).then_some(c)
    }

    fn hierarchy(&mut self) {
        let ir = self.ir;
        let mods = ir.modules.alive.len() as usize;
        let mut edges: Vec<Vec<u32>> = vec![Vec::new(); mods];
        let mut is_callee = vec![false; mods];
        for i in 0..ir.insts.alive.len() {
            let m = *ir.insts.module.get(i);
            if !*ir.insts.alive.get(i) || !self.live_module(m) {
                continue;
            }
            if let Some(c) = self.callee_of(i) {
                edges[m as usize].push(c);
                is_callee[c as usize] = true;
                if self.has_tri[c as usize] {
                    self.err(
                        BIT0112,
                        i,
                        format!(
                            "{}: {} has a tri-state port and cannot be instantiated",
                            BInstId::new(i),
                            BModuleId::new(c)
                        ),
                    );
                }
            }
        }
        // Callees first, by an iterative depth-first search.
        let mut color = vec![0u8; mods];
        let mut order: Vec<u32> = Vec::new();
        let mut reported = BTreeSet::new();
        for start in 0..ir.modules.alive.len() {
            if color[start as usize] != 0 || !self.live_module(start) {
                continue;
            }
            color[start as usize] = 1;
            let mut stack = vec![(start, 0usize)];
            while let Some(top) = stack.last_mut() {
                let (m, k) = *top;
                if let Some(&c) = edges[m as usize].get(k) {
                    top.1 += 1;
                    match color[c as usize] {
                        0 => {
                            color[c as usize] = 1;
                            stack.push((c, 0));
                        }
                        1 if reported.insert(c) => self.err(
                            BIT0111,
                            c,
                            format!(
                                "{}: it instantiates itself, directly or not",
                                BModuleId::new(c)
                            ),
                        ),
                        _ => {}
                    }
                } else {
                    color[m as usize] = 2;
                    order.push(m);
                    stack.pop();
                }
            }
        }
        let mut loops = Loops::new(self);
        for m in order {
            loops.module(self, m, is_callee[m as usize]);
        }
        self.found.append(&mut loops.found);
    }
}

/// The search for loops through logic, with the summaries of the modules checked so far.
struct Loops {
    summaries: Vec<Option<Summary>>,
    nodes_of: Vec<Vec<u32>>,
    color: Vec<u8>,
    stamp: Vec<u32>,
    generation: u32,
    found: Vec<(u32, Diagnostic)>,
}

impl Loops {
    fn new(v: &Verifier<'_>) -> Self {
        let mods = v.ir.modules.alive.len() as usize;
        let mut nodes_of = vec![Vec::new(); mods];
        for n in 1..v.node_count() {
            let m = *v.ir.nodes.module.get(n) as usize;
            if *v.ir.nodes.alive.get(n) && m < mods {
                nodes_of[m].push(n);
            }
        }
        Loops {
            summaries: vec![None; mods],
            nodes_of,
            color: vec![0; v.node_count() as usize],
            stamp: vec![0; v.node_count() as usize],
            generation: 0,
            found: Vec::new(),
        }
    }

    /// Pushes `raw` when it is a live node of `module` other than node 0.
    fn dep(v: &Verifier<'_>, module: u32, raw: u32, out: &mut Vec<u32>) {
        let n = raw >> 1;
        if raw != NONE && n != 0 && v.live(n) && *v.ir.nodes.module.get(n) == module {
            out.push(n);
        }
    }

    /// The nodes that `n` reads through logic. A flop and a latch read nothing, a clock gate
    /// reads its clock, a cell reads every input, an instance reads by the callee summary.
    fn deps(&self, v: &Verifier<'_>, n: u32) -> Vec<u32> {
        let ir = v.ir;
        let module = *ir.nodes.module.get(n);
        let [f0, f1] = *ir.nodes.fanin.get(n);
        let mut out = Vec::new();
        match *ir.nodes.kind.get(n) {
            NodeKind::And | NodeKind::Xor => {
                Self::dep(v, module, f0, &mut out);
                Self::dep(v, module, f1, &mut out);
            }
            NodeKind::ClockGate => {
                if f0 < ir.seqs.node.len() {
                    Self::dep(v, module, ir.seqs.ctrl.get(f0)[0], &mut out);
                }
            }
            NodeKind::CellOut => {
                if f0 < ir.cells.alive.len()
                    && *ir.cells.alive.get(f0)
                    && let Some(range) = pin_range(*ir.cells.pins.get(f0), ir.cells.pin_lit.len())
                {
                    for i in range {
                        Self::dep(v, module, *ir.cells.pin_lit.get(i), &mut out);
                    }
                }
            }
            NodeKind::InstOut => {
                if f0 < ir.insts.alive.len() && *ir.insts.alive.get(f0) {
                    let summary = v
                        .callee_of(f0)
                        .and_then(|c| self.summaries[c as usize].as_ref());
                    let range = pin_range(*ir.insts.pins.get(f0), ir.insts.pin_lit.len());
                    if let (Some(summary), Some(range)) = (summary, range) {
                        for &j in summary.get(f1 as usize).map_or(&[][..], Vec::as_slice) {
                            let at = range.start + j;
                            if at < range.end {
                                Self::dep(v, module, *ir.insts.pin_lit.get(at), &mut out);
                            }
                        }
                    }
                }
            }
            NodeKind::Const0 | NodeKind::Input | NodeKind::Dff | NodeKind::Latch => {}
        }
        out
    }

    fn module(&mut self, v: &Verifier<'_>, m: u32, needs_summary: bool) {
        self.cycles(v, m);
        if needs_summary {
            self.summarize(v, m);
        }
    }

    fn cycles(&mut self, v: &Verifier<'_>, m: u32) {
        let mut reported = BTreeSet::new();
        for i in 0..self.nodes_of[m as usize].len() {
            let start = self.nodes_of[m as usize][i];
            if self.color[start as usize] != 0 {
                continue;
            }
            self.color[start as usize] = 1;
            let mut stack = vec![(start, self.deps(v, start), 0usize)];
            while let Some(top) = stack.last_mut() {
                if let Some(&d) = top.1.get(top.2) {
                    top.2 += 1;
                    match self.color[d as usize] {
                        0 => {
                            self.color[d as usize] = 1;
                            let deps = self.deps(v, d);
                            stack.push((d, deps, 0));
                        }
                        1 if reported.insert(d) => self.found.push((
                            d,
                            Diagnostic::error(
                                BIT0103,
                                format!("{}: it is on a loop through logic", NodeId::new(d)),
                            ),
                        )),
                        _ => {}
                    }
                } else {
                    self.color[top.0 as usize] = 2;
                    stack.pop();
                }
            }
        }
    }

    /// What each output port of `m` reads combinationally, as input port indices.
    fn summarize(&mut self, v: &Verifier<'_>, m: u32) {
        let ir = v.ir;
        let mut summary: Summary = Vec::new();
        for &p in &v.outs[m as usize] {
            self.generation += 1;
            let mut reads = BTreeSet::new();
            let driver = *ir.ports.driver.get(p);
            let mut todo = Vec::new();
            Self::dep(v, m, driver, &mut todo);
            while let Some(n) = todo.pop() {
                if self.stamp[n as usize] == self.generation {
                    continue;
                }
                self.stamp[n as usize] = self.generation;
                if *ir.nodes.kind.get(n) == NodeKind::Input {
                    let port = ir.nodes.fanin.get(n)[0];
                    if port < ir.ports.dir.len() && *ir.ports.dir.get(port) == BitPortDir::In {
                        reads.insert(v.in_index[port as usize]);
                    }
                }
                todo.extend(self.deps(v, n));
            }
            summary.push(reads.into_iter().collect());
        }
        self.summaries[m as usize] = Some(summary);
    }
}
