//! The trace of one clock tree on the netlist: from its root through repeaters to its
//! leaves, breadth first. `cts.adopt` and the transaction hook share it; only the source of
//! the pins of a net differs ([`Loads`]).
//!
//! Work and memory are those of the tree: the nodes, one visited-net set and one pin buffer,
//! all sized by the tree, never by the design.

use std::collections::HashSet;

use craft_api::diag::Diagnostic;
use craft_core::id::{NetId, PinId};
use craft_db::{Csr, Design};

use crate::codes::{NOT_A_TREE, TRACE_LOOP};
use crate::netlist::{Load, View, net_name, obj_name, pin_net};
use crate::record::{NONE, NodeData, Obj, Role, Stage, Tree, TreeMeta};

/// Where the trace finds the pins on a net.
pub(crate) trait Loads: Sync {
    /// Appends the live pins on `net` (any order, repeats allowed) to `out`.
    fn pins(&self, net: NetId, out: &mut Vec<PinId>);
}

/// The pins of every net of a design, built in parallel: one pass over the pin table.
pub(crate) struct AllLoads(pub Csr);

impl AllLoads {
    /// The table of `d`. The pin table is cut into fixed blocks, so the pairs and the table
    /// are the same at any thread count.
    pub fn build(d: &Design) -> Result<AllLoads, Diagnostic> {
        const BLOCK: u32 = 1 << 16;
        let n = d.pins.len();
        let blocks: Vec<u32> = (0..n.div_ceil(BLOCK)).collect();
        let parts = craft_kernel::try_map(&blocks, |_, &b| {
            let lo = b * BLOCK;
            let hi = lo.saturating_add(BLOCK).min(n);
            Ok((lo..hi)
                .filter_map(|p| {
                    let pin = PinId::new(p);
                    pin_net(d, pin).map(|net| (net.raw(), pin))
                })
                .collect::<Vec<_>>())
        })?;
        let pairs: Vec<(u32, PinId)> = parts.into_iter().flatten().collect();
        Ok(AllLoads(craft_kernel::csr_from_pairs(
            d.nets.len() as usize,
            &pairs,
        )?))
    }
}

impl Loads for AllLoads {
    fn pins(&self, net: NetId, out: &mut Vec<PinId>) {
        if net.index() < self.0.rows() {
            out.extend_from_slice(self.0.row(net.index()));
        }
    }
}

/// A gate that a traced tree ends in.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct GateEnd {
    /// The input pin on the tree.
    pub pin: PinId,
    pub out: Option<PinId>,
    /// A plain gate, which is a gate only where it leads to a clock pin.
    pub plain: bool,
}

/// A traced tree: the tree, and the gates it ends in.
pub(crate) struct Traced {
    pub tree: Tree,
    /// In the order of the trace.
    pub gates: Vec<GateEnd>,
}

impl Traced {
    /// Makes sinks of the gates for which `data` holds.
    pub fn end_where(&mut self, data: impl Fn(&GateEnd) -> bool) {
        let mut pins = Vec::new();
        self.gates.retain(|g| {
            let d = data(g);
            if d {
                pins.push(g.pin);
            }
            !d
        });
        if pins.is_empty() {
            return;
        }
        pins.sort_unstable();
        for i in 0..self.tree.len() {
            if let Obj::Pin(p) = self.tree.obj(i)
                && self.tree.role(i) == Role::Gate
                && pins.binary_search(&p).is_ok()
            {
                self.tree.gate_to_sink(i);
            }
        }
    }
}

/// Why a trace stopped.
pub(crate) enum TraceError {
    /// A net was reached twice: the net and the pin that reached it again.
    Loop(NetId, Obj),
    /// The tree could not be built (an invariant of the trace is broken).
    Tree(String),
}

impl TraceError {
    /// The error as a diagnostic, naming `clocks`.
    pub fn diagnostic(&self, d: &Design, clocks: &[String]) -> Diagnostic {
        match self {
            TraceError::Loop(n, o) => Diagnostic::new(
                TRACE_LOOP,
                format!(
                    "the tree of clock {} reaches net `{}` twice, the second time through `{}`",
                    clocks.join(", "),
                    net_name(d, *n),
                    obj_name(d, *o)
                ),
            ),
            TraceError::Tree(e) => Diagnostic::new(
                NOT_A_TREE,
                format!("the tree of clock {} is not a tree: {e}", clocks.join(", ")),
            ),
        }
    }
}

/// The values a node keeps across a trace: its routing rule, detour, owned flag and stage, by
/// object. Sorted by object key.
pub(crate) struct Keep(Vec<(u64, u16, i32, bool, Stage)>);

impl Keep {
    /// Nothing kept: new nodes take rule 0, no detour, and repeaters are owned.
    pub fn none() -> Keep {
        Keep(Vec::new())
    }

    /// The values of the nodes of `t`.
    pub fn of(t: &Tree) -> Keep {
        let mut v: Vec<(u64, u16, i32, bool, Stage)> = (0..t.len())
            .filter_map(|i| {
                t.obj(i)
                    .key()
                    .map(|k| (k, t.rule(i), t.detour(i), t.owned(i), t.stage(i)))
            })
            .collect();
        v.sort_unstable_by_key(|e| e.0);
        Keep(v)
    }

    fn get(&self, obj: Obj) -> Option<(u16, i32, bool, Stage)> {
        let k = obj.key()?;
        let i = self.0.partition_point(|e| e.0 < k);
        self.0
            .get(i)
            .filter(|e| e.0 == k)
            .map(|e| (e.1, e.2, e.3, e.4))
    }
}

/// Traces the tree of `root`, which drives `root_net`. Every plain gate is a gate of it: the
/// caller decides which of them lead to a clock pin (`lead.rs`).
pub(crate) fn trace(
    v: &View<'_>,
    loads: &dyn Loads,
    meta: TreeMeta,
    root: Obj,
    root_net: NetId,
    keep: &Keep,
) -> Result<Traced, TraceError> {
    let node = |role: Role, obj: Obj, net: Option<NetId>, parent: u32| {
        let (rule, detour, owned, stage) =
            keep.get(obj)
                .unwrap_or((0, 0, role.is_repeater(), Stage::None));
        NodeData {
            role,
            obj,
            owned: owned && role.is_repeater(),
            net,
            parent,
            at: v.at(obj),
            rule,
            detour,
            stage: if role.is_repeater() {
                stage
            } else {
                Stage::None
            },
        }
    };
    let mut nodes = vec![node(Role::Root, root, Some(root_net), NONE)];
    let mut gates = Vec::new();
    let mut seen: HashSet<u32> = HashSet::new();
    seen.insert(root_net.raw());
    // The pin that drives the net of each driver node, left out of its loads.
    let mut drive_pin: Vec<Option<PinId>> = vec![match root {
        Obj::Pin(p) => Some(p),
        _ => None,
    }];
    let mut buf: Vec<PinId> = Vec::new();
    let mut i = 0usize;
    while i < nodes.len() {
        let here = nodes[i];
        let (true, Some(net)) = (here.role.drives(), here.net) else {
            i += 1;
            continue;
        };
        let parent = u32::try_from(i).map_err(|_| TraceError::Tree("too many nodes".into()))?;
        buf.clear();
        loads.pins(net, &mut buf);
        buf.retain(|&p| Some(p) != drive_pin[i] && pin_net(v.d, p) == Some(net));
        buf.sort_unstable();
        buf.dedup();
        for &p in &buf {
            let (role, out) = v.role_of(p);
            let obj = Obj::Pin(p);
            match role {
                Role::Buffer | Role::Inverter => {
                    let out_net = out.and_then(|o| pin_net(v.d, o));
                    if let Some(n) = out_net
                        && !seen.insert(n.raw())
                    {
                        return Err(TraceError::Loop(n, obj));
                    }
                    nodes.push(node(role, obj, out_net, parent));
                    drive_pin.push(out);
                }
                Role::Gate => {
                    gates.push(GateEnd {
                        pin: p,
                        out,
                        plain: matches!(v.load(p), Load::Plain(_)),
                    });
                    nodes.push(node(role, obj, None, parent));
                    drive_pin.push(None);
                }
                _ => {
                    nodes.push(node(Role::Sink, obj, None, parent));
                    drive_pin.push(None);
                }
            }
        }
        for port in v.ports_on(net) {
            let obj = crate::record::Obj::Port(port);
            if obj == root {
                continue;
            }
            nodes.push(node(Role::Sink, obj, None, parent));
            drive_pin.push(None);
        }
        i += 1;
    }
    let tree = Tree::new(meta, &nodes).map_err(TraceError::Tree)?;
    Ok(Traced { tree, gates })
}
