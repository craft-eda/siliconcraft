//! The clock tree record: the extension `ctree` of a design.
//!
//! A record holds a list of trees and the user data of clock tree synthesis (skew groups,
//! balance points, exceptions). A tree starts at a root (a clock source, or the output of a
//! clock gate of the tree above) and follows nets through buffers and inverters to its
//! leaves: gates (clock gates and the plain gates that lead to a clock pin, whose outputs root
//! the trees below) and sinks (register clock pins and every other load). Each tree stores its nodes as columns
//! (struct of arrays) in breadth-first order, so the children of a node are one contiguous
//! range and no node owns an allocation of its own.
//!
//! Nodes name design rows (pins, ports, nets) by ID; compaction renumbers them
//! ([`Extension::remap`]) and the transaction hook ([`Extension::absorb`], `hook.rs`) keeps
//! them up to date. Lookups by pin, port and net are binary searches in a sorted index built
//! with the record, never scans.
//!
//! Memory: per node 27 bytes of columns (flags 1, object 4, net 4, parent 4, x 4, y 4, rule 2,
//! detour 4) plus 4 bytes of the child offset, and 16 bytes of the pin index; a driver adds 12
//! bytes to the net index. About 47 bytes per node.

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_core::geom::{Dbu, Point};
use craft_core::id::{DpRegionId, NetId, PinId, PortId};
use craft_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use craft_db::{Column, ExtReader, Extension, ExtensionDef};
use serde::{Deserialize, Serialize};

use crate::codes::{
    DROPPED_COMPACTION, DROPPED_EDIT, DROPPED_KERNEL, DROPPED_NO_LIBRARY, DROPPED_NOT_A_TREE,
    DROPPED_PLACEMENT,
};

/// Marks "none" in the stored columns: no parent, no net, no object.
pub const NONE: u32 = u32::MAX;

/// The format byte of the section `ctree.record`. A change of the layout of an existing
/// field bumps it.
pub const FORMAT: u8 = 1;

/// The extension definition of the clock tree record.
pub static CTREE: ExtensionDef = ExtensionDef {
    name: "ctree",
    about: "The clock tree record: the clock trees of the design with the role, parent, place and routing rule of each node, and the user data of clock tree synthesis.",
    sections: &[SectionDoc {
        name: "ctree.record",
        kind: ElemKind::U8,
        doc: "A format byte (1), then the postcard encoding of the record: the state (no trees, live, or dropped with the code and message of the reason), the trees in order of their roots (pins before ports, by ID), each with its metadata (clocks, the gate input pin of the tree above, builder, scenario, skew target, knob values) and its node columns in breadth-first order (flags with the role, the stage of a repeater, object, net, parent, x, y, routing rule, detour), and the user data (skew groups, balance points, exceptions, each sorted by name). The reader checks the format byte, that encoding the decoded value gives the same bytes, and that the record is in canonical form: equal column lengths, one root first, parents before children, children sorted by object, roles and flags valid, numbers finite, trees and user data sorted.",
    }],
    load,
};

/// The role of a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Role {
    /// The start of a tree: a clock source, or the output of a gate of the tree above.
    Root,
    /// A non-inverting repeater; its object is its input pin.
    Buffer,
    /// An inverting repeater; its object is its input pin.
    Inverter,
    /// A cell whose output roots a tree below: a clock gate, a plain gate that leads to a clock
    /// pin, or a repeater whose output is the source of another clock. Its object is its input
    /// pin on the tree. It ends the tree.
    Gate,
    /// A load of the tree that ends it: a register clock pin, a data pin, the input of a plain
    /// gate that leads to no clock pin, an output port.
    Sink,
    /// A point of the planned topology with no cell.
    Steiner,
}

impl Role {
    /// The code stored in the flags: `Root` 0, `Buffer` 1, `Inverter` 2, `Gate` 3, `Sink` 4,
    /// `Steiner` 5. Codes are never renumbered.
    #[must_use]
    pub fn code(self) -> u8 {
        match self {
            Role::Root => 0,
            Role::Buffer => 1,
            Role::Inverter => 2,
            Role::Gate => 3,
            Role::Sink => 4,
            Role::Steiner => 5,
        }
    }

    /// The role of a stored code.
    #[must_use]
    pub fn from_code(c: u8) -> Option<Role> {
        Some(match c {
            0 => Role::Root,
            1 => Role::Buffer,
            2 => Role::Inverter,
            3 => Role::Gate,
            4 => Role::Sink,
            5 => Role::Steiner,
            _ => return None,
        })
    }

    /// Whether a node of this role drives a net: the root and the repeaters.
    #[must_use]
    pub fn drives(self) -> bool {
        matches!(self, Role::Root | Role::Buffer | Role::Inverter)
    }

    /// Whether a node of this role is a repeater.
    #[must_use]
    pub fn is_repeater(self) -> bool {
        matches!(self, Role::Buffer | Role::Inverter)
    }

    /// The name used in reports.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Role::Root => "root",
            Role::Buffer => "buffer",
            Role::Inverter => "inverter",
            Role::Gate => "gate",
            Role::Sink => "sink",
            Role::Steiner => "steiner",
        }
    }
}

const ROLE_MASK: u8 = 0x07;
const STAGE_MASK: u8 = 0x38;
const STAGE_SHIFT: u8 = 3;
const PORT: u8 = 0x40;
const OWNED: u8 = 0x80;

/// What a repeater of a built tree is for, as the builder says it. Trees that were not
/// built (adopted) and nodes that are not repeaters have `None`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Stage {
    /// Not known: an adopted tree, or a node that is not a repeater.
    #[default]
    None,
    /// A stage of the clustering, from the leaf clusters up.
    Cluster,
    /// A repeater of a line: the way to the top of the tree or a gathering level.
    Line,
    /// A delay stage that makes up the lead of a node over its level.
    Delay,
    /// A stage the balance of a built tree added.
    Tune,
    /// The buffer of the root pin.
    Root,
}

impl Stage {
    /// Every stage, in code order.
    pub const ALL: [Stage; 6] = [
        Stage::None,
        Stage::Cluster,
        Stage::Line,
        Stage::Delay,
        Stage::Tune,
        Stage::Root,
    ];

    /// The code stored in the flags (bits 3 to 5); codes are never renumbered.
    #[must_use]
    pub fn code(self) -> u8 {
        match self {
            Stage::None => 0,
            Stage::Cluster => 1,
            Stage::Line => 2,
            Stage::Delay => 3,
            Stage::Tune => 4,
            Stage::Root => 5,
        }
    }

    /// The stage of a stored code.
    #[must_use]
    pub fn from_code(c: u8) -> Option<Stage> {
        Stage::ALL.get(usize::from(c)).copied()
    }

    /// The name used in reports.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Stage::None => "unknown",
            Stage::Cluster => "cluster",
            Stage::Line => "line",
            Stage::Delay => "delay",
            Stage::Tune => "tune",
            Stage::Root => "root",
        }
    }
}

/// What a node is in the netlist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Obj {
    /// A pin of a cell.
    Pin(PinId),
    /// A port of the top module.
    Port(PortId),
    /// No object: a Steiner point.
    Point,
}

impl Obj {
    /// The key of the record's index: pins first, then ports, each by ID.
    #[must_use]
    pub fn key(self) -> Option<u64> {
        match self {
            Obj::Pin(p) => Some(u64::from(p.raw())),
            Obj::Port(p) => Some((1 << 32) | u64::from(p.raw())),
            Obj::Point => None,
        }
    }
}

/// One node, as builders and the trace hand it to [`Tree::new`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NodeData {
    /// The role.
    pub role: Role,
    /// The object.
    pub obj: Obj,
    /// Whether `cts.remove` takes the node out: set for repeaters that clock tree synthesis
    /// made or adopted.
    pub owned: bool,
    /// The net the node drives (root and repeaters; a Steiner point carries the net of its
    /// driver), or `None`.
    pub net: Option<NetId>,
    /// The index of the parent in the list given to [`Tree::new`], or [`NONE`] for the root.
    pub parent: u32,
    /// The embedding point in DBU: the pin or I/O pin location, or the planned point.
    pub at: Point,
    /// The routing rule of the wire to the parent; 0 is the default rule.
    pub rule: u16,
    /// Wire added to the wire to the parent for balance, in DBU, at least 0.
    pub detour: Dbu,
    /// What the repeater is for; `Stage::None` for any other node.
    pub stage: Stage,
}

/// The data of a tree that is not a node.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TreeMeta {
    /// The clocks defined on the root, in constraint order; for a tree below a gate, the
    /// clocks of the tree above.
    pub clocks: Vec<String>,
    /// The input pin of the gate of the tree above whose output is the root, if any.
    pub parent_gate: Option<u32>,
    /// The builder name and version, or `adopted`.
    pub builder: String,
    /// The timing scenario the tree was built or adopted in.
    pub scenario: u32,
    /// The skew target in ps the tree was built to; `None` for an adopted tree.
    pub target_skew_ps: Option<f64>,
    /// The knob values that matter to the builder, sorted by name.
    pub knobs: Vec<(String, String)>,
}

impl TreeMeta {
    /// The metadata of an adopted tree of `clocks` in scenario 0.
    #[must_use]
    pub fn adopted(clocks: Vec<String>, parent_gate: Option<PinId>) -> TreeMeta {
        TreeMeta {
            clocks,
            parent_gate: parent_gate.map(PinId::raw),
            builder: "adopted".to_owned(),
            scenario: 0,
            target_skew_ps: None,
            knobs: Vec::new(),
        }
    }
}

/// One clock tree: its metadata and its node columns in breadth-first order.
#[derive(Clone, Debug, PartialEq)]
pub struct Tree {
    meta: TreeMeta,
    flags: Vec<u8>,
    obj: Vec<u32>,
    net: Vec<u32>,
    parent: Vec<u32>,
    x: Vec<Dbu>,
    y: Vec<Dbu>,
    rule: Vec<u16>,
    detour: Vec<Dbu>,
    /// Derived: the first child of each node; the children of `i` are
    /// `first_child[i]..first_child[i + 1]` over the nodes in order (one past the end last).
    first_child: Vec<u32>,
}

/// The sort key of a node among its siblings.
fn sibling_key(n: &NodeData) -> (u8, u32, Dbu, Dbu) {
    match n.obj {
        Obj::Pin(p) => (0, p.raw(), 0, 0),
        Obj::Port(p) => (1, p.raw(), 0, 0),
        Obj::Point => (2, 0, n.at.x, n.at.y),
    }
}

impl Tree {
    /// A tree from its nodes in any order, put into canonical form: breadth-first from the
    /// root, the children of a node sorted by object (pins by ID, then ports by ID, then
    /// Steiner points by place).
    ///
    /// # Errors
    /// What is wrong: no node or more than one root, a parent out of range, a node the root
    /// does not reach, a root that is not of role `Root` or a `Root` below it, a negative
    /// detour, an object that does not fit the role, or a net on a leaf.
    pub fn new(meta: TreeMeta, nodes: &[NodeData]) -> Result<Tree, String> {
        let n = nodes.len();
        let n32 = u32::try_from(n).map_err(|_| "has more than 2^32 nodes".to_owned())?;
        if n32 == NONE {
            return Err("has too many nodes".to_owned());
        }
        let mut root = None;
        let mut count = vec![0u32; n + 1];
        for (i, d) in nodes.iter().enumerate() {
            if d.parent == NONE {
                if root.replace(i).is_some() {
                    return Err("has more than one root".to_owned());
                }
            } else if d.parent >= n32 {
                return Err(format!("node {i} has parent {} out of range", d.parent));
            } else {
                count[d.parent as usize] += 1;
            }
            check_node(i, d)?;
        }
        let root = root.ok_or_else(|| "has no root".to_owned())?;
        if nodes[root].role != Role::Root {
            return Err("starts at a node that is not a root".to_owned());
        }
        // Children lists by counting sort, then each sorted by key.
        let mut start = vec![0u32; n + 1];
        for i in 0..n {
            start[i + 1] = start[i] + count[i];
        }
        let mut fill = start.clone();
        let mut kids = vec![0u32; n - 1];
        for (i, d) in nodes.iter().enumerate() {
            if d.parent != NONE {
                let p = d.parent as usize;
                kids[fill[p] as usize] = u32::try_from(i).unwrap_or(NONE);
                fill[p] += 1;
            }
        }
        for i in 0..n {
            let s = &mut kids[start[i] as usize..start[i + 1] as usize];
            s.sort_by_key(|&k| sibling_key(&nodes[k as usize]));
            if s.windows(2)
                .any(|w| sibling_key(&nodes[w[0] as usize]) == sibling_key(&nodes[w[1] as usize]))
            {
                return Err(format!("node {i} has two children with the same object"));
            }
        }
        // Breadth-first order.
        let mut order: Vec<u32> = Vec::with_capacity(n);
        let mut new_of = vec![NONE; n];
        order.push(u32::try_from(root).unwrap_or(NONE));
        new_of[root] = 0;
        let mut head = 0;
        while head < order.len() {
            let old = order[head] as usize;
            for &k in &kids[start[old] as usize..start[old + 1] as usize] {
                new_of[k as usize] = u32::try_from(order.len()).unwrap_or(NONE);
                order.push(k);
            }
            head += 1;
        }
        if order.len() != n {
            return Err("has nodes that the root does not reach".to_owned());
        }
        let mut t = Tree {
            meta,
            flags: Vec::with_capacity(n),
            obj: Vec::with_capacity(n),
            net: Vec::with_capacity(n),
            parent: Vec::with_capacity(n),
            x: Vec::with_capacity(n),
            y: Vec::with_capacity(n),
            rule: Vec::with_capacity(n),
            detour: Vec::with_capacity(n),
            first_child: Vec::new(),
        };
        for &o in &order {
            let d = &nodes[o as usize];
            let (obj, port) = match d.obj {
                Obj::Pin(p) => (p.raw(), 0),
                Obj::Port(p) => (p.raw(), PORT),
                Obj::Point => (NONE, 0),
            };
            t.flags.push(
                d.role.code()
                    | port
                    | if d.owned { OWNED } else { 0 }
                    | (d.stage.code() << STAGE_SHIFT),
            );
            t.obj.push(obj);
            t.net.push(d.net.map_or(NONE, NetId::raw));
            t.parent.push(if d.parent == NONE {
                NONE
            } else {
                new_of[d.parent as usize]
            });
            t.x.push(d.at.x);
            t.y.push(d.at.y);
            t.rule.push(d.rule);
            t.detour.push(d.detour);
        }
        t.derive();
        Ok(t)
    }

    /// Fills the derived columns.
    fn derive(&mut self) {
        let n = self.parent.len();
        let mut first = vec![0u32; n + 1];
        // Parents are non-decreasing after the root, so the children of `i` start after the
        // children of every node before it.
        let mut next = 1u32;
        let mut p = 1usize;
        for (i, f) in first.iter_mut().enumerate().take(n) {
            *f = next;
            while p < n && self.parent[p] as usize == i {
                p += 1;
                next += 1;
            }
        }
        first[n] = next;
        self.first_child = first;
    }

    /// The metadata.
    #[must_use]
    pub fn meta(&self) -> &TreeMeta {
        &self.meta
    }

    /// The number of nodes.
    #[must_use]
    pub fn len(&self) -> u32 {
        u32::try_from(self.flags.len()).unwrap_or(NONE)
    }

    /// Whether the tree has no node; never true for a tree made by [`Tree::new`].
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.flags.is_empty()
    }

    /// The role of node `i`.
    ///
    /// # Panics
    /// When `i` is out of range, as every node accessor.
    #[must_use]
    pub fn role(&self, i: u32) -> Role {
        Role::from_code(self.flags[i as usize] & ROLE_MASK).unwrap_or(Role::Steiner)
    }

    /// Whether `cts.remove` takes node `i` out.
    #[must_use]
    pub fn owned(&self, i: u32) -> bool {
        self.flags[i as usize] & OWNED != 0
    }

    /// The object of node `i`.
    #[must_use]
    pub fn obj(&self, i: u32) -> Obj {
        let ix = i as usize;
        match self.obj[ix] {
            NONE => Obj::Point,
            o if self.flags[ix] & PORT != 0 => Obj::Port(PortId::new(o)),
            o => Obj::Pin(PinId::new(o)),
        }
    }

    /// The net node `i` drives, or `None`.
    #[must_use]
    pub fn net(&self, i: u32) -> Option<NetId> {
        match self.net[i as usize] {
            NONE => None,
            n => Some(NetId::new(n)),
        }
    }

    /// The parent of node `i`; `None` for the root (node 0).
    #[must_use]
    pub fn parent(&self, i: u32) -> Option<u32> {
        match self.parent[i as usize] {
            NONE => None,
            p => Some(p),
        }
    }

    /// The children of node `i`, a range of node indices.
    #[must_use]
    pub fn children(&self, i: u32) -> std::ops::Range<u32> {
        let ix = i as usize;
        self.first_child[ix]..self.first_child[ix + 1]
    }

    /// The embedding point of node `i`.
    #[must_use]
    pub fn at(&self, i: u32) -> Point {
        let ix = i as usize;
        Point {
            x: self.x[ix],
            y: self.y[ix],
        }
    }

    /// The routing rule of the wire from node `i` to its parent.
    #[must_use]
    pub fn rule(&self, i: u32) -> u16 {
        self.rule[i as usize]
    }

    /// What the repeater `i` is for, as the builder said it.
    #[must_use]
    pub fn stage(&self, i: u32) -> Stage {
        Stage::from_code((self.flags[i as usize] & STAGE_MASK) >> STAGE_SHIFT).unwrap_or_default()
    }

    /// The detour of the wire from node `i` to its parent, in DBU.
    #[must_use]
    pub fn detour(&self, i: u32) -> Dbu {
        self.detour[i as usize]
    }

    /// The planned wire from node `i` to its parent in DBU: the rectilinear distance plus the
    /// detour; 0 for the root.
    #[must_use]
    pub fn wire(&self, i: u32) -> i64 {
        let Some(p) = self.parent(i) else {
            return 0;
        };
        let (a, b) = (self.at(i), self.at(p));
        (i64::from(a.x) - i64::from(b.x)).abs()
            + (i64::from(a.y) - i64::from(b.y)).abs()
            + i64::from(self.detour(i))
    }

    /// The level of each node: the number of repeaters and gates from the root to it,
    /// the node included; 0 for the root.
    #[must_use]
    pub fn levels(&self) -> Vec<u32> {
        let mut out = vec![0u32; self.flags.len()];
        for i in 1..self.len() {
            let p = self.parent[i as usize] as usize;
            let own = u32::from(matches!(
                self.role(i),
                Role::Buffer | Role::Inverter | Role::Gate
            ));
            out[i as usize] = out[p] + own;
        }
        out
    }

    /// Node `i` as [`NodeData`], with its parent index.
    #[must_use]
    pub fn node(&self, i: u32) -> NodeData {
        NodeData {
            role: self.role(i),
            obj: self.obj(i),
            owned: self.owned(i),
            net: self.net(i),
            parent: self.parent[i as usize],
            at: self.at(i),
            rule: self.rule(i),
            detour: self.detour(i),
            stage: self.stage(i),
        }
    }

    /// The node of object `obj` by a walk over the tree. Lookups use
    /// [`ClockTreeRecord::find`], a binary search.
    #[must_use]
    pub fn position(&self, obj: Obj) -> Option<u32> {
        (0..self.len()).find(|&i| self.obj(i) == obj)
    }

    /// The root object.
    #[must_use]
    pub fn root(&self) -> Obj {
        self.obj(0)
    }

    /// Sets the gate of the tree above whose output is the root.
    pub(crate) fn set_parent_gate(&mut self, gate_in: PinId) {
        self.meta.parent_gate = Some(gate_in.raw());
    }

    /// Makes a sink of the gate node `i`. Both are leaves, and the order of the nodes does not
    /// read the role, so the tree stays in canonical form.
    pub(crate) fn gate_to_sink(&mut self, i: u32) {
        let f = &mut self.flags[i as usize];
        *f = (*f & !ROLE_MASK) | Role::Sink.code();
    }

    /// The same tree with every row ID renumbered, or the first ID that the map drops.
    fn remap(&self, map: &craft_db::Remap) -> Result<Tree, String> {
        let mut t = self.clone();
        for i in 0..self.flags.len() {
            let o = self.obj[i];
            if o != NONE {
                t.obj[i] = if self.flags[i] & PORT != 0 {
                    map.ports
                        .get(o as usize)
                        .copied()
                        .flatten()
                        .ok_or_else(|| format!("port#{o}"))?
                        .raw()
                } else {
                    map.pins
                        .get(o as usize)
                        .copied()
                        .flatten()
                        .ok_or_else(|| format!("pin#{o}"))?
                        .raw()
                };
            }
            let n = self.net[i];
            if n != NONE {
                t.net[i] = map
                    .nets
                    .get(n as usize)
                    .copied()
                    .flatten()
                    .ok_or_else(|| format!("net#{n}"))?
                    .raw();
            }
        }
        if let Some(g) = self.meta.parent_gate {
            t.meta.parent_gate = Some(
                map.pins
                    .get(g as usize)
                    .copied()
                    .flatten()
                    .ok_or_else(|| format!("pin#{g}"))?
                    .raw(),
            );
        }
        // Renumbering keeps the order of IDs, so siblings stay sorted; check it anyway.
        let nodes: Vec<NodeData> = (0..t.len()).map(|i| t.node(i)).collect();
        Tree::new(t.meta.clone(), &nodes)
    }
}

fn check_node(i: usize, d: &NodeData) -> Result<(), String> {
    if d.detour < 0 {
        return Err(format!("node {i} has a negative detour"));
    }
    if (d.role == Role::Steiner) != (d.obj == Obj::Point) {
        return Err(format!(
            "node {i}: a Steiner point and only it has no object"
        ));
    }
    if matches!(d.role, Role::Buffer | Role::Inverter | Role::Gate) && matches!(d.obj, Obj::Port(_))
    {
        return Err(format!("node {i}: a cell node names a port"));
    }
    if d.role == Role::Root && d.parent != NONE {
        return Err(format!("node {i} is a root below another node"));
    }
    if matches!(d.role, Role::Gate | Role::Sink) && d.net.is_some() {
        return Err(format!("node {i}: a leaf drives no net"));
    }
    if d.owned && !d.role.is_repeater() {
        return Err(format!("node {i}: only a repeater is owned"));
    }
    if d.stage != Stage::None && !d.role.is_repeater() {
        return Err(format!("node {i}: only a repeater has a stage"));
    }
    Ok(())
}

/// Why a record holds no trees any more.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DropReason {
    /// An edit the hooks cannot express (`CTR0101`).
    Edit,
    /// A placement command moved the sinks (`CTR0102`).
    Placement,
    /// A compaction dropped a row the record named (`CTR0103`).
    Compaction,
    /// The design lost its library set (`CTR0104`).
    NoLibrary,
    /// A kernel limit stopped the hook (`CTR0105`).
    Kernel,
    /// The trace of an edited tree gave no tree (`CTR0106`).
    NotATree,
}

impl DropReason {
    fn code(&self) -> craft_api::diag::Code {
        match self {
            DropReason::Edit => DROPPED_EDIT,
            DropReason::Placement => DROPPED_PLACEMENT,
            DropReason::Compaction => DROPPED_COMPACTION,
            DropReason::NoLibrary => DROPPED_NO_LIBRARY,
            DropReason::Kernel => DROPPED_KERNEL,
            DropReason::NotATree => DROPPED_NOT_A_TREE,
        }
    }
}

/// The state of a record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    /// No trees: no adoption ran, or `cts.remove` took them out. User data may exist.
    Absent,
    /// The trees match the netlist and the placement: the fact `clock_tree`.
    Live,
    /// The trees were dropped; the reason and the message of the note.
    Dropped(DropReason, String),
}

/// A skew group: pins balanced together.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SkewGroup {
    /// The name.
    pub name: String,
    /// The pins and ports by flat name, sorted, without repeats.
    pub pins: Vec<String>,
    /// The skew target in ps, if set.
    pub target_skew_ps: Option<f64>,
}

/// A balance point: a pin treated as a sink with an offset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BalancePoint {
    /// The pin or port by flat name.
    pub pin: String,
    /// The latency the pin needs on top of the tree, in ps.
    pub offset_ps: f64,
}

/// The user data of clock tree synthesis, kept across adoption and removal.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UserData {
    /// Skew groups, sorted by name.
    pub groups: Vec<SkewGroup>,
    /// Balance points, sorted by pin.
    pub balance_points: Vec<BalancePoint>,
    /// Pins left out of balancing, sorted, without repeats.
    pub exclude: Vec<String>,
}

impl UserData {
    /// Whether it holds nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty() && self.balance_points.is_empty() && self.exclude.is_empty()
    }

    fn check(&self) -> Result<(), String> {
        let canon = |v: f64| v.is_finite() && v.to_bits() != (-0.0f64).to_bits();
        if self.groups.windows(2).any(|w| w[0].name >= w[1].name) {
            return Err("skew groups are not sorted by name".to_owned());
        }
        for g in &self.groups {
            if g.pins.windows(2).any(|w| w[0] >= w[1]) {
                return Err(format!("the pins of skew group {} are not sorted", g.name));
            }
            if g.target_skew_ps.is_some_and(|v| !canon(v) || v < 0.0) {
                return Err(format!("skew group {} has a bad target", g.name));
            }
        }
        if self.balance_points.windows(2).any(|w| w[0].pin >= w[1].pin) {
            return Err("balance points are not sorted by pin".to_owned());
        }
        if self.balance_points.iter().any(|b| !canon(b.offset_ps)) {
            return Err("a balance point has a bad offset".to_owned());
        }
        if self.exclude.windows(2).any(|w| w[0] >= w[1]) {
            return Err("exceptions are not sorted".to_owned());
        }
        Ok(())
    }
}

/// Where a node is: a tree of the record and a node of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeRef {
    /// The tree index.
    pub tree: u32,
    /// The node index in the tree.
    pub node: u32,
}

/// The lookups of a record, built with it.
#[derive(Clone, Debug, Default, PartialEq)]
struct Index {
    /// Object key, tree, node; sorted by key.
    objs: Vec<(u64, u32, u32)>,
    /// Net, tree, node of each driver; sorted by net.
    nets: Vec<(u32, u32, u32)>,
}

impl Index {
    fn build(trees: &[Arc<Tree>]) -> Index {
        // Per tree in parallel, then one sort; keys are unique in a valid record.
        type Part = (Vec<(u64, u32, u32)>, Vec<(u32, u32, u32)>);
        let parts: Vec<Part> = craft_kernel::try_map(trees, |t, tree| {
            let t32 = u32::try_from(t).unwrap_or(NONE);
            let mut objs = Vec::with_capacity(tree.flags.len());
            let mut nets = Vec::new();
            for i in 0..tree.len() {
                if let Some(k) = tree.obj(i).key() {
                    objs.push((k, t32, i));
                }
                if let (true, Some(n)) = (tree.role(i).drives(), tree.net(i)) {
                    nets.push((n.raw(), t32, i));
                }
            }
            Ok((objs, nets))
        })
        .unwrap_or_default();
        let mut objs: Vec<(u64, u32, u32)> =
            Vec::with_capacity(parts.iter().map(|p| p.0.len()).sum());
        let mut nets = Vec::with_capacity(parts.iter().map(|p| p.1.len()).sum());
        for (o, n) in parts {
            objs.extend(o);
            nets.extend(n);
        }
        craft_kernel::sort_by(&mut objs, Ord::cmp);
        craft_kernel::sort_by(&mut nets, Ord::cmp);
        Index { objs, nets }
    }
}

/// The clock tree record: the value of the extension `ctree`.
#[derive(Clone, Debug, PartialEq)]
pub struct ClockTreeRecord {
    state: State,
    trees: Vec<Arc<Tree>>,
    user: Arc<UserData>,
    index: Arc<Index>,
}

impl Default for ClockTreeRecord {
    fn default() -> Self {
        ClockTreeRecord {
            state: State::Absent,
            trees: Vec::new(),
            user: Arc::new(UserData::default()),
            index: Arc::new(Index::default()),
        }
    }
}

/// The sort key of a tree: its root.
fn root_key(t: &Tree) -> u64 {
    t.root().key().unwrap_or(u64::MAX)
}

impl ClockTreeRecord {
    /// A live record of `trees` (any order; sorted by root here) with `user`.
    ///
    /// # Errors
    /// Two trees with the same root, or a root with no object.
    pub fn live(mut trees: Vec<Arc<Tree>>, user: Arc<UserData>) -> Result<Self, String> {
        trees.sort_by_key(|t| root_key(t));
        if trees.iter().any(|t| t.root().key().is_none()) {
            return Err("a tree root has no object".to_owned());
        }
        if trees.windows(2).any(|w| root_key(&w[0]) == root_key(&w[1])) {
            return Err("two trees have the same root".to_owned());
        }
        let index = Arc::new(Index::build(&trees));
        if index.objs.windows(2).any(|w| w[0].0 == w[1].0) {
            return Err("name one pin or port in two nodes".to_owned());
        }
        if index.nets.windows(2).any(|w| w[0].0 == w[1].0) {
            return Err("drive one net from two nodes".to_owned());
        }
        Ok(ClockTreeRecord {
            state: State::Live,
            trees,
            user,
            index,
        })
    }

    /// The record with no trees, in state `state`, keeping the user data.
    #[must_use]
    pub fn without_trees(&self, state: State) -> Self {
        ClockTreeRecord {
            state,
            trees: Vec::new(),
            user: Arc::clone(&self.user),
            index: Arc::new(Index::default()),
        }
    }

    /// The record with other user data.
    #[must_use]
    pub fn with_user(&self, user: UserData) -> Self {
        ClockTreeRecord {
            user: Arc::new(user),
            ..self.clone()
        }
    }

    /// The record of `design`, if it has one.
    #[must_use]
    pub fn of(design: &craft_db::Design) -> Option<&ClockTreeRecord> {
        design
            .extensions
            .get(CTREE.name)
            .and_then(|e| e.downcast_ref::<ClockTreeRecord>())
    }

    /// The state.
    #[must_use]
    pub fn state(&self) -> &State {
        &self.state
    }

    /// Whether the trees match the netlist and the placement.
    #[must_use]
    pub fn is_live(&self) -> bool {
        self.state == State::Live
    }

    /// The note of a dropped record, `None` otherwise.
    #[must_use]
    pub fn drop_note(&self) -> Option<Diagnostic> {
        match &self.state {
            State::Dropped(r, m) => Some(Diagnostic::new(r.code(), m.clone())),
            _ => None,
        }
    }

    /// The trees, sorted by root.
    #[must_use]
    pub fn trees(&self) -> &[Arc<Tree>] {
        &self.trees
    }

    /// The user data.
    #[must_use]
    pub fn user(&self) -> &UserData {
        &self.user
    }

    /// The shared user data.
    #[must_use]
    pub fn user_arc(&self) -> Arc<UserData> {
        Arc::clone(&self.user)
    }

    /// The node of a pin or port, by binary search.
    #[must_use]
    pub fn find(&self, obj: Obj) -> Option<NodeRef> {
        let k = obj.key()?;
        let i = self.index.objs.partition_point(|e| e.0 < k);
        self.index
            .objs
            .get(i)
            .filter(|e| e.0 == k)
            .map(|e| NodeRef {
                tree: e.1,
                node: e.2,
            })
    }

    /// The nets that carry a clock: every net a node of a tree drives (the root, the
    /// repeaters and the outputs of clock gates, which are roots of trees below), in net ID
    /// order. Empty when the record is not live.
    #[must_use]
    pub fn clock_nets(&self) -> Vec<NetId> {
        self.index.nets.iter().map(|e| NetId::new(e.0)).collect()
    }

    /// The node that drives `net`, by binary search.
    #[must_use]
    pub fn driver_of(&self, net: NetId) -> Option<NodeRef> {
        let k = net.raw();
        let i = self.index.nets.partition_point(|e| e.0 < k);
        self.index
            .nets
            .get(i)
            .filter(|e| e.0 == k)
            .map(|e| NodeRef {
                tree: e.1,
                node: e.2,
            })
    }

    /// The nodes of the pins of instance `inst` (buffers and gates by their input pin, sinks
    /// by their pin), by the instance's own pin list and the index.
    #[must_use]
    #[doc(hidden)]
    pub fn nodes_of_inst(
        &self,
        d: &craft_db::Design,
        inst: craft_core::id::InstId,
    ) -> Vec<NodeRef> {
        crate::netlist::inst_pins(d, inst)
            .filter_map(|p| self.find(Obj::Pin(p)))
            .collect()
    }

    /// The tree at `r.tree`.
    #[must_use]
    pub fn tree(&self, t: u32) -> Option<&Arc<Tree>> {
        self.trees.get(t as usize)
    }

    /// The number of nodes of all trees.
    #[must_use]
    pub fn node_count(&self) -> u64 {
        self.trees.iter().map(|t| u64::from(t.len())).sum()
    }

    pub(crate) fn replace_trees(&self, trees: Vec<Arc<Tree>>) -> Result<Self, String> {
        ClockTreeRecord::live(trees, Arc::clone(&self.user))
    }

    fn to_bytes(&self) -> Result<Vec<u8>, postcard::Error> {
        let trees: Vec<TreeRef<'_>> = self
            .trees
            .iter()
            .map(|t| TreeRef {
                meta: &t.meta,
                flags: &t.flags,
                obj: &t.obj,
                net: &t.net,
                parent: &t.parent,
                x: &t.x,
                y: &t.y,
                rule: &t.rule,
                detour: &t.detour,
            })
            .collect();
        let body = BodyRef {
            state: &self.state,
            trees,
            user: &self.user,
        };
        let mut out = vec![FORMAT];
        out.extend(postcard::to_stdvec(&body)?);
        Ok(out)
    }

    /// A record from the bytes of `ctree.record`.
    ///
    /// # Errors
    /// What is wrong with the bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<ClockTreeRecord, String> {
        let Some((&format, body)) = bytes.split_first() else {
            return Err("is empty".to_owned());
        };
        if format != FORMAT {
            return Err(format!("has an unknown format {format}"));
        }
        let (b, rest) =
            postcard::take_from_bytes::<Body>(body).map_err(|e| format!("does not decode: {e}"))?;
        if !rest.is_empty() {
            return Err("has bytes after the record".to_owned());
        }
        b.user.check()?;
        let mut trees = Vec::with_capacity(b.trees.len());
        for (k, tb) in b.trees.into_iter().enumerate() {
            let t = tb.into_tree().map_err(|e| format!("tree {k} {e}"))?;
            trees.push(Arc::new(t));
        }
        if trees.windows(2).any(|w| root_key(&w[0]) >= root_key(&w[1])) {
            return Err("trees are not sorted by root".to_owned());
        }
        if b.state != State::Live && !trees.is_empty() {
            return Err("has trees but is not live".to_owned());
        }
        let rec = ClockTreeRecord {
            index: Arc::new(Index::build(&trees)),
            state: b.state,
            trees,
            user: Arc::new(b.user),
        };
        let again = rec
            .to_bytes()
            .map_err(|e| format!("does not encode: {e}"))?;
        if again[1..] != *body {
            return Err("is not in canonical form".to_owned());
        }
        if rec.index.objs.windows(2).any(|w| w[0].0 == w[1].0) {
            return Err("names one pin or port in two nodes".to_owned());
        }
        if rec.index.nets.windows(2).any(|w| w[0].0 == w[1].0) {
            return Err("names one net as driven by two nodes".to_owned());
        }
        Ok(rec)
    }
}

#[derive(Serialize)]
struct TreeRef<'a> {
    meta: &'a TreeMeta,
    flags: &'a [u8],
    obj: &'a [u32],
    net: &'a [u32],
    parent: &'a [u32],
    x: &'a [Dbu],
    y: &'a [Dbu],
    rule: &'a [u16],
    detour: &'a [Dbu],
}

#[derive(Serialize)]
struct BodyRef<'a> {
    state: &'a State,
    trees: Vec<TreeRef<'a>>,
    user: &'a UserData,
}

#[derive(Deserialize)]
struct TreeBody {
    meta: TreeMeta,
    flags: Vec<u8>,
    obj: Vec<u32>,
    net: Vec<u32>,
    parent: Vec<u32>,
    x: Vec<Dbu>,
    y: Vec<Dbu>,
    rule: Vec<u16>,
    detour: Vec<Dbu>,
}

impl TreeBody {
    fn into_tree(self) -> Result<Tree, String> {
        let n = self.flags.len();
        if [
            self.obj.len(),
            self.net.len(),
            self.parent.len(),
            self.x.len(),
            self.y.len(),
            self.rule.len(),
            self.detour.len(),
        ]
        .iter()
        .any(|&l| l != n)
        {
            return Err("has columns of different lengths".to_owned());
        }
        let m = &self.meta;
        if m.target_skew_ps
            .is_some_and(|v| !v.is_finite() || v < 0.0 || v.to_bits() == (-0.0f64).to_bits())
        {
            return Err("has a bad skew target".to_owned());
        }
        if m.knobs.windows(2).any(|w| w[0].0 >= w[1].0) {
            return Err("has knobs that are not sorted".to_owned());
        }
        if m.parent_gate == Some(NONE) {
            return Err("has a bad parent gate".to_owned());
        }
        let mut nodes = Vec::with_capacity(n);
        for i in 0..n {
            let f = self.flags[i];
            let role = Role::from_code(f & ROLE_MASK)
                .ok_or_else(|| format!("node {i} has an unknown role"))?;
            // The role, stage, port and owned bits cover the byte: only a stage can be unknown.
            let stage = Stage::from_code((f & STAGE_MASK) >> STAGE_SHIFT)
                .ok_or_else(|| format!("node {i} has an unknown stage"))?;
            if stage != Stage::None && !role.is_repeater() {
                return Err(format!("node {i} has a stage and is not a repeater"));
            }
            let obj = match (self.obj[i], f & PORT != 0) {
                (NONE, false) => Obj::Point,
                (NONE, true) => return Err(format!("node {i} is a port with no ID")),
                (o, true) => Obj::Port(PortId::new(o)),
                (o, false) => Obj::Pin(PinId::new(o)),
            };
            nodes.push(NodeData {
                role,
                obj,
                owned: f & OWNED != 0,
                net: (self.net[i] != NONE).then(|| NetId::new(self.net[i])),
                parent: self.parent[i],
                at: Point {
                    x: self.x[i],
                    y: self.y[i],
                },
                rule: self.rule[i],
                detour: self.detour[i],
                stage,
            });
        }
        if nodes.first().is_none_or(|d| d.parent != NONE) {
            return Err("does not start with its root".to_owned());
        }
        let t = Tree::new(self.meta, &nodes)?;
        // Canonical: the stored order is the order `Tree::new` makes.
        if t.parent != self.parent || t.obj != self.obj || t.flags != self.flags {
            return Err("is not in canonical order".to_owned());
        }
        Ok(t)
    }
}

#[derive(Deserialize)]
struct Body {
    state: State,
    trees: Vec<TreeBody>,
    user: UserData,
}

fn load(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let col = r.column("ctree.record", Some::<u8>)?;
    let bytes: Vec<u8> = col.iter().copied().collect();
    let rec = ClockTreeRecord::from_bytes(&bytes).map_err(|e| r.malformed("ctree.record", &e))?;
    Ok(Arc::new(rec))
}

impl Extension for ClockTreeRecord {
    fn def(&self) -> &'static ExtensionDef {
        &CTREE
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        let bytes = self.to_bytes().map_err(|e| CheckpointError::Malformed {
            what: format!("the clock tree record does not encode: {e}"),
        })?;
        let mut col: Column<u8> = Column::new();
        for b in bytes {
            col.push(b);
        }
        Ok(vec![RawSection {
            stored: None,
            name: "ctree.record",
            kind: ElemKind::U8,
            rows: u64::from(col.len()),
            chunk: Box::new(move |i| col.chunk(i).to_vec()),
        }])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other
            .downcast_ref::<ClockTreeRecord>()
            .is_some_and(|o| self.state == o.state && self.trees == o.trees && self.user == o.user)
    }

    fn retag(&self, _: DpRegionId, _: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
        None
    }

    fn dp_region_modules(&self, _: DpRegionId) -> Vec<u32> {
        Vec::new()
    }

    fn dp_region_tag_end(&self) -> u32 {
        0
    }

    fn wants_absorb(&self) -> bool {
        self.is_live() && !self.trees.is_empty()
    }

    fn absorb(&self, cx: &craft_db::CommitCx<'_>) -> craft_db::Absorbed {
        crate::hook::absorb(self, cx)
    }

    fn remap(&self, map: &craft_db::Remap) -> Option<Arc<dyn Extension>> {
        if self.trees.is_empty() {
            return None;
        }
        let mut trees = Vec::with_capacity(self.trees.len());
        for t in &self.trees {
            match t.remap(map) {
                Ok(t) => trees.push(Arc::new(t)),
                Err(row) => {
                    let msg = format!(
                        "the clock tree record named {row}, which the compaction dropped; the record no longer holds the trees"
                    );
                    return Some(Arc::new(
                        self.without_trees(State::Dropped(DropReason::Compaction, msg)),
                    ));
                }
            }
        }
        match self.replace_trees(trees) {
            Ok(r) => Some(Arc::new(r)),
            Err(e) => Some(Arc::new(self.without_trees(State::Dropped(
                DropReason::Compaction,
                format!("the clock tree record does not survive the compaction: {e}"),
            )))),
        }
    }
}
