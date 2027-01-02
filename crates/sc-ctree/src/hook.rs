//! The transaction hook of the record: every commit that touches a clock tree brings the
//! record up to date before it is published.
//!
//! The operations of the commit name the trees they touch, by the record's index: a pin
//! connected to or from a net a tree drives, a pin, cell or port of a node resized, moved or
//! deleted, an I/O pin of a port node shaped, placed or deleted (a port node sits at its
//! first live I/O pin; a new one is unplaced at the origin, where a port without pins sits),
//! a net of a tree deleted or tied. Each touched tree is traced again on the design after the
//! commit, in parallel, one task per tree; the pins on a net come from the record
//! (the loads of a net a tree drives are its nodes) and from the connections of the commit,
//! so no pass over the design is made. A bulk transaction, a new library set, a new top
//! module and a bulk placement retrace every tree; a bulk netlist edit reads the pin table
//! once.
//!
//! The trace absorbs resizes (a repeater stays a repeater; buffer and inverter swap roles),
//! repeaters added or taken out, moves of every node, and sinks that come or go. It keeps the
//! routing rule, detour and owned flag of every node that stays. A tree traced again has no
//! Steiner points: the planned topology of its nets is the star from each driver.
//!
//! A plain gate on a clock net is a gate of the record only where it leads to a clock pin, else a
//! sink (`lead.rs`). A plain gate that was on the tree before, with its output on the same net,
//! keeps its role. For a new one the nets behind it are read, and for that the pin table once;
//! the same holds for the gate above a traced tree that has no clock pin left, and for the gates
//! that are sinks when an edit may give one of them a way to a clock pin: it puts a clock pin, or
//! a pin of a cell that drives a net of a tree, on a net that no tree drives. A cell behind such
//! a gate that leads to clock pins no tree reached before the edit is not looked for: those
//! registers stay off the trees until the next adoption.
//!
//! Edits it cannot express drop the trees, keep the user data and return the note
//! `CTR0101` naming the cell: a gate that comes or goes (a clock gate, or a plain gate that
//! leads to a clock pin, put on or taken off a clock net; a plain gate that now leads to a clock
//! pin, or no longer does), a root that no longer drives a net, a trace that reaches a net
//! twice, or trees that meet (one pin or net in two trees after the traces, refused when the
//! record is made again). A sink that moves from one tree to another is absorbed: both trees
//! are touched and traced again.
//!
//! Cost: the binary searches of each operation, plus the nodes of the touched trees, plus the
//! pin table for the questions above. Memory: per task the nodes of its tree, and the table.

use std::sync::Arc;

use craft_core::id::{InstId, NetId, PinId};
use craft_db::{Absorbed, CommitCx, Design, Op};

use crate::lead::{Leads, out_net};
use crate::netlist::{
    Load, View, inst_pins, load, master_pin, net_name, obj_name, pin_inst, pin_live, pin_net,
    pin_of,
};
use crate::record::{ClockTreeRecord, DropReason, NONE, Obj, Role, State, Tree};
use crate::trace::{AllLoads, GateEnd, Keep, Loads, TraceError, Traced, trace};

/// The pins on a net after the commit, from the record and the commit's connections.
struct EditLoads<'a> {
    rec: &'a ClockTreeRecord,
    before: &'a Design,
    after: &'a Design,
    /// (net, pin) of every `connect` to a net, sorted.
    connects: Vec<(u32, PinId)>,
}

/// The pins of the children of node `i`, through Steiner points.
fn node_pins(t: &Tree, i: u32, out: &mut Vec<PinId>) {
    for c in t.children(i) {
        match t.obj(c) {
            Obj::Pin(p) => out.push(p),
            Obj::Point => node_pins(t, c, out),
            Obj::Port(_) => {}
        }
    }
}

impl Loads for EditLoads<'_> {
    fn pins(&self, net: NetId, out: &mut Vec<PinId>) {
        if let Some(r) = self.rec.driver_of(net)
            && let Some(t) = self.rec.tree(r.tree)
        {
            node_pins(t, r.node, out);
        } else if net.raw() < self.before.nets.len() {
            // A net that existed and that no tree drove: its pins are not in the record. It is
            // reached only when a repeater of a tree is put on a net that was there before,
            // which no clock tree edit does; read the pin table for it.
            let d = self.after;
            out.extend(
                (0..d.pins.len())
                    .map(PinId::new)
                    .filter(|&p| pin_net(d, p) == Some(net)),
            );
        }
        let k = net.raw();
        let lo = self.connects.partition_point(|e| e.0 < k);
        out.extend(
            self.connects[lo..]
                .iter()
                .take_while(|e| e.0 == k)
                .map(|e| e.1),
        );
    }
}

/// The port of I/O pin `pin`, if it is a row of `d`.
fn io_port(d: &Design, pin: craft_core::id::IoPinId) -> Option<craft_core::id::PortId> {
    (pin.raw() < d.io_pins.len()).then(|| *d.io_pins.port.get(pin.raw()))
}

/// What the operations of a commit touch.
struct Touched {
    /// Every tree.
    all: bool,
    /// The role of every plain gate is open: the operations do not say what is connected to
    /// what, or the cells of the library changed.
    roles: bool,
    trees: Vec<u32>,
    connects: Vec<(u32, PinId)>,
}

fn touched(rec: &ClockTreeRecord, cx: &CommitCx<'_>) -> Touched {
    let mut t = Touched {
        all: false,
        roles: false,
        trees: Vec::new(),
        connects: Vec::new(),
    };
    let Some(ops) = cx.ops else {
        t.all = true;
        t.roles = true;
        return t;
    };
    let obj = |o: Obj, trees: &mut Vec<u32>| {
        if let Some(r) = rec.find(o) {
            trees.push(r.tree);
        }
    };
    let net = |n: Option<NetId>, trees: &mut Vec<u32>| {
        if let Some(r) = n.and_then(|n| rec.driver_of(n)) {
            trees.push(r.tree);
        }
    };
    let inst = |d: &Design, i: InstId, trees: &mut Vec<u32>| {
        for p in inst_pins(d, i) {
            if let Some(r) = rec.find(Obj::Pin(p)) {
                trees.push(r.tree);
            }
        }
    };
    for op in ops {
        match op {
            Op::Connect {
                pin,
                inst: i,
                net: n,
                prev,
            } => {
                net(*n, &mut t.trees);
                net(*prev, &mut t.trees);
                obj(Obj::Pin(*pin), &mut t.trees);
                // A pin of a repeater that is not its node pin: its output.
                inst(cx.before, *i, &mut t.trees);
                if let Some(n) = n {
                    t.connects.push((n.raw(), *pin));
                }
            }
            Op::SetMaster { inst: i, .. } | Op::Place { inst: i, .. } => {
                inst(cx.after, *i, &mut t.trees);
            }
            Op::DeleteInst { inst: i, nets } => {
                inst(cx.before, *i, &mut t.trees);
                for n in nets {
                    net(Some(*n), &mut t.trees);
                }
            }
            Op::ConnectPort { port, net: n, prev } => {
                obj(Obj::Port(*port), &mut t.trees);
                net(*n, &mut t.trees);
                net(*prev, &mut t.trees);
            }
            Op::DeletePort { port, net: n, .. } => {
                obj(Obj::Port(*port), &mut t.trees);
                net(*n, &mut t.trees);
            }
            Op::SetNetConstant { net: n, .. } => net(Some(*n), &mut t.trees),
            // A port node sits at its first live I/O pin. A new I/O pin is unplaced at the
            // origin with no shape, where a port without pins sits too, so adding one moves
            // nothing until it is shaped or placed.
            Op::SetIoPinShape { pin, .. } | Op::PlaceIoPin { pin, .. } => {
                if let Some(p) = io_port(cx.after, *pin) {
                    obj(Obj::Port(p), &mut t.trees);
                }
            }
            Op::DeleteIoPin { pin } => {
                if let Some(p) = io_port(cx.before, *pin) {
                    obj(Obj::Port(p), &mut t.trees);
                }
            }
            Op::DeleteNets { nets } => {
                for n in nets {
                    net(Some(*n), &mut t.trees);
                }
            }
            Op::ReplacePlaceColumns { .. } => t.all = true,
            Op::SetLibs { .. } | Op::SetTop { .. } | Op::DeleteModules { .. } | Op::Bulk(_) => {
                t.all = true;
                t.roles = true;
            }
            _ => {}
        }
    }
    t.trees.sort_unstable();
    t.trees.dedup();
    t.connects.sort_unstable();
    t.connects.dedup();
    t
}

/// The name of the cell of a pin, for notes.
fn cell_of(d: &Design, pin: PinId) -> String {
    pin_inst(d, pin)
        .filter(|i| i.raw() < d.insts.len())
        .map_or_else(|| format!("{pin}"), |i| d.inst_name(i).into_owned())
}

/// The gate input pins of a tree, sorted.
fn gates_of(t: &Tree) -> Vec<PinId> {
    let mut g: Vec<PinId> = (0..t.len())
        .filter(|&i| t.role(i) == Role::Gate)
        .filter_map(|i| match t.obj(i) {
            Obj::Pin(p) => Some(p),
            _ => None,
        })
        .collect();
    g.sort_unstable();
    g
}

/// Why the trees are dropped: the reason and the message.
type Drop = (DropReason, String);

/// Traces tree `ti` again, every plain gate on it a gate.
fn retrace(
    rec: &ClockTreeRecord,
    ti: u32,
    v: &View<'_>,
    loads: &dyn Loads,
) -> Result<Traced, Drop> {
    let d = v.d;
    let Some(old) = rec.tree(ti) else {
        return Err((
            DropReason::NotATree,
            format!("tree {ti} is not in the record"),
        ));
    };
    let clocks = old.meta().clocks.join(", ");
    let root = old.root();
    let net = match root {
        Obj::Pin(p) => pin_live(d, p)
            .then(|| v.master_pin(p))
            .flatten()
            .filter(|(m, ix, _)| m.pins[*ix].direction == craft_db::library::PinDirection::Output)
            .and_then(|_| pin_net(d, p)),
        Obj::Port(p) => (p.raw() < d.ports.len() && d.ports.is_alive(p))
            .then(|| d.ports.net_of(p))
            .flatten()
            .filter(|n| n.raw() < d.nets.len() && d.nets.is_alive(*n)),
        Obj::Point => None,
    };
    let Some(net) = net else {
        return Err((
            DropReason::Edit,
            format!(
                "the root `{}` of the tree of clock {clocks} no longer drives a net",
                obj_name(d, root)
            ),
        ));
    };
    trace(v, loads, old.meta().clone(), root, net, &Keep::of(old)).map_err(|e| {
        let why = match e {
            TraceError::Loop(..) => DropReason::Edit,
            TraceError::Tree(_) => DropReason::NotATree,
        };
        (why, e.diagnostic(d, &old.meta().clocks).message.clone())
    })
}

/// Checks that the tree `t` has the gates of `old`, the tree before the edit: gates come and go
/// only with an edit the record cannot follow.
fn same_gates(rec: &ClockTreeRecord, d: &Design, old: &Tree, t: &Tree) -> Result<(), Drop> {
    let (was, now) = (gates_of(old), gates_of(t));
    if was == now {
        return Ok(());
    }
    let clocks = old.meta().clocks.join(", ");
    let role_in = |r: Option<crate::record::NodeRef>| {
        r.and_then(|r| rec.tree(r.tree).map(|t| t.role(r.node)))
    };
    if let Some(p) = now.iter().find(|p| was.binary_search(p).is_err()) {
        if role_in(rec.find(Obj::Pin(*p))) == Some(Role::Sink) {
            return Err((DropReason::Edit, now_leads(d, *p, &clocks)));
        }
        let on = pin_net(d, *p).map_or_else(String::new, |n| net_name(d, n));
        return Err((
            DropReason::Edit,
            format!(
                "cell `{}`, which is a gate that leads to a clock pin, is now on clock net `{on}` of clock {clocks}",
                cell_of(d, *p)
            ),
        ));
    }
    if let Some(p) = was.iter().find(|p| now.binary_search(p).is_err()) {
        if t.position(Obj::Pin(*p)).is_some() {
            return Err((DropReason::Edit, no_longer_leads(d, *p, &clocks)));
        }
        return Err((
            DropReason::Edit,
            format!("gate `{}` left the tree of clock {clocks}", cell_of(d, *p)),
        ));
    }
    Ok(())
}

fn now_leads(d: &Design, pin: PinId, clocks: &str) -> String {
    format!(
        "gate `{}`, where clock {clocks} ended, now leads to a clock pin",
        cell_of(d, pin)
    )
}

fn no_longer_leads(d: &Design, pin: PinId, clocks: &str) -> String {
    format!(
        "gate `{}` of clock {clocks} no longer leads to a clock pin",
        cell_of(d, pin)
    )
}

/// The keys of the roots of `rec` that are sources of a clock: those with no gate above, and
/// those below a gate that have clocks of their own.
fn sources(rec: &ClockTreeRecord) -> Vec<u64> {
    rec.trees()
        .iter()
        .filter(|t| {
            let above = t
                .meta()
                .parent_gate
                .and_then(|g| rec.find(Obj::Pin(PinId::new(g))))
                .and_then(|r| rec.tree(r.tree));
            above.is_none_or(|a| a.meta().clocks != t.meta().clocks)
        })
        .filter_map(|t| t.root().key())
        .collect()
}

/// The pins that an edit put on a net and that may give a plain gate a way to a clock pin: clock
/// pins, and pins of cells that drive a net of a tree. Those that are on a tree after the edit
/// are no such way; the caller leaves them out.
fn new_ways(rec: &ClockTreeRecord, d: &Design, connects: &[(u32, PinId)]) -> Vec<PinId> {
    let Some(libs) = d.libs.as_deref() else {
        return Vec::new();
    };
    let is_way = |net: u32, pin: PinId| {
        if pin_net(d, pin) != Some(NetId::new(net)) {
            return false;
        }
        let Some((m, ix, inst)) = master_pin(d, libs, pin) else {
            return false;
        };
        let Ok(from) = u16::try_from(ix) else {
            return false;
        };
        m.pins[ix].direction != craft_db::library::PinDirection::Output
            && (m.is_clock_pin(from)
                || m.clock_goes_to(from).into_iter().any(|o| {
                    pin_of(d, inst, m, usize::from(o))
                        .and_then(|o| pin_net(d, o))
                        .is_some_and(|n| rec.driver_of(n).is_some())
                }))
    };
    connects
        .iter()
        .filter(|&&(n, p)| is_way(n, p))
        .map(|&(_, p)| p)
        .collect()
}

/// The roles of the plain gates on the trees after an edit.
struct Roles<'a> {
    rec: &'a ClockTreeRecord,
    cx: &'a CommitCx<'a>,
    view: &'a View<'a>,
    leads: Leads,
    /// The pins of every net, read when a question needs them.
    table: Option<AllLoads>,
}

impl Roles<'_> {
    /// Finds whether `nets` lead to a clock pin.
    fn ask(&mut self, nets: Vec<NetId>) -> Result<(), Drop> {
        if nets.is_empty() {
            return Ok(());
        }
        let kernel = |e: craft_api::diag::Diagnostic| (DropReason::Kernel, e.message.clone());
        let table = match self.table.take() {
            Some(t) => t,
            None => AllLoads::build(self.cx.after).map_err(kernel)?,
        };
        let table = self.table.insert(table);
        self.leads.find(self.view, table, nets).map_err(kernel)
    }

    /// Whether plain gate `g` leads to a clock pin by its role before the edit: it was a plain
    /// gate on the trees then, and its output is on the same net. `None` when that says nothing.
    fn before(&self, g: &GateEnd) -> Option<bool> {
        let r = self.rec.find(Obj::Pin(g.pin))?;
        let role = self.rec.tree(r.tree)?.role(r.node);
        let d = self.cx.before;
        let Load::Plain(out) = load(d, d.libs.as_deref()?, g.pin) else {
            return None;
        };
        (out.and_then(|o| pin_net(d, o)) == out_net(self.view, g)).then_some(role == Role::Gate)
    }

    /// Whether traced tree `t` holds a clock pin, or a gate that leads to one (`data` are the
    /// plain gates that do not, or not for sure, sorted).
    fn holds_clock_pin(&self, t: &Traced, data: &[PinId]) -> bool {
        t.gates.iter().any(|g| {
            if g.plain {
                !self.leads.at_source(g.out) && data.binary_search(&g.pin).is_err()
            } else {
                matches!(self.view.load(g.pin), Load::Gate(_))
            }
        }) || (0..t.tree.len()).any(|i| {
            matches!((t.tree.role(i), t.tree.obj(i)), (Role::Sink, Obj::Pin(p))
            if self.view.master_pin(p).is_some_and(|(m, ix, _)| {
                u16::try_from(ix).is_ok_and(|ix| m.is_clock_pin(ix))
            }))
        })
    }

    /// The plain gate nearest above tree `t`, through the repeaters that stand as gates; none
    /// when a clock gate or the source of a clock comes first.
    fn plain_above(&self, t: &Tree) -> Option<GateEnd> {
        let mut t = t;
        for _ in 0..=self.rec.trees().len() {
            let Obj::Pin(root) = t.root() else {
                return None;
            };
            if self.leads.at_source(Some(root)) {
                return None;
            }
            let pin = PinId::new(t.meta().parent_gate?);
            match self.view.load(pin) {
                Load::Plain(out) => {
                    return Some(GateEnd {
                        pin,
                        out,
                        plain: true,
                    });
                }
                Load::Repeater(..) => {}
                Load::Gate(_) | Load::Sink => return None,
            }
            t = self.rec.tree(self.rec.find(Obj::Pin(pin))?.tree)?;
        }
        None
    }

    /// Makes sinks of the plain gates of `traced` that lead to no clock pin; `all` when no role
    /// before the edit counts. Serial but for the reading of the nets: a look at each plain gate
    /// and at the first clock pin of each traced tree.
    fn settle(&mut self, traced: &mut [Traced], all: bool) -> Result<(), Drop> {
        let (mut data, mut open) = (Vec::new(), Vec::new());
        for g in traced.iter().flat_map(|t| &t.gates) {
            if !g.plain || self.leads.at_source(g.out) {
                continue;
            }
            match if all { None } else { self.before(g) } {
                Some(true) => {}
                Some(false) => data.push(g.pin),
                None => open.push(*g),
            }
        }
        // The gates that led to a clock pin and have a traced tree below with none left.
        let mut lost: Vec<GateEnd> = Vec::new();
        if !all {
            let mut unsure: Vec<PinId> = data.clone();
            unsure.extend(open.iter().map(|g| g.pin));
            unsure.sort_unstable();
            for t in traced.iter() {
                if t.tree.meta().parent_gate.is_some() && !self.holds_clock_pin(t, &unsure) {
                    lost.extend(self.plain_above(&t.tree));
                }
            }
        }
        let nets = open
            .iter()
            .chain(&lost)
            .filter_map(|g| out_net(self.view, g))
            .collect();
        self.ask(nets)?;
        let leads = |g: &GateEnd| self.leads.leads(out_net(self.view, g));
        if let Some(g) = lost.iter().find(|g| !leads(g)) {
            let clocks = self
                .rec
                .find(Obj::Pin(g.pin))
                .and_then(|r| self.rec.tree(r.tree))
                .map_or_else(String::new, |t| t.meta().clocks.join(", "));
            return Err((
                DropReason::Edit,
                no_longer_leads(self.cx.after, g.pin, &clocks),
            ));
        }
        data.extend(open.iter().filter(|g| !leads(g)).map(|g| g.pin));
        data.sort_unstable();
        for t in traced {
            t.end_where(|g| data.binary_search(&g.pin).is_ok());
        }
        Ok(())
    }

    /// Checks that no sink of `after`, the record after the edit, is a plain gate that leads to
    /// a clock pin. One pass over the sinks, in parallel by tree.
    fn no_sink_leads(&mut self, after: &ClockTreeRecord) -> Result<(), Drop> {
        let view = self.view;
        let parts = craft_kernel::try_map(after.trees(), |_, t| {
            let mut v = Vec::new();
            for i in 0..t.len() {
                if let (Role::Sink, Obj::Pin(pin)) = (t.role(i), t.obj(i))
                    && let Load::Plain(out) = view.load(pin)
                    && let Some(n) = out.and_then(|o| pin_net(view.d, o))
                {
                    v.push((pin, n));
                }
            }
            Ok(v)
        })
        .map_err(|e| (DropReason::Kernel, e.message.clone()))?;
        self.ask(parts.iter().flatten().map(|s| s.1).collect())?;
        for (t, part) in after.trees().iter().zip(&parts) {
            if let Some((pin, _)) = part.iter().find(|s| self.leads.leads(Some(s.1))) {
                let clocks = t.meta().clocks.join(", ");
                return Err((DropReason::Edit, now_leads(view.d, *pin, &clocks)));
            }
        }
        Ok(())
    }
}

/// The record with its trees dropped for `msg`, and the note.
fn dropped(rec: &ClockTreeRecord, why: DropReason, msg: &str) -> Absorbed {
    let r = rec.without_trees(State::Dropped(
        why,
        format!("the clock tree record was dropped: {msg}"),
    ));
    let notes = r.drop_note().into_iter().collect();
    Absorbed::Replace(Arc::new(r), notes)
}

/// The record after the commit, the same when no node changed.
fn follow(
    rec: &ClockTreeRecord,
    cx: &CommitCx<'_>,
    mut t: Touched,
    ways: &[PinId],
) -> Result<ClockTreeRecord, Drop> {
    let roots: Vec<u64> = rec.trees().iter().filter_map(|t| t.root().key()).collect();
    let view = View::new(cx.after, roots).ok_or_else(|| {
        (
            DropReason::NoLibrary,
            "the design has no library set".to_owned(),
        )
    })?;
    let kernel = |e: craft_api::diag::Diagnostic| (DropReason::Kernel, e.message.clone());
    let mut roles = Roles {
        rec,
        cx,
        view: &view,
        leads: Leads::new(sources(rec)),
        table: match cx.ops {
            None => Some(AllLoads::build(cx.after).map_err(kernel)?),
            Some(_) => None,
        },
    };
    let edit_loads = EditLoads {
        rec,
        before: cx.before,
        after: cx.after,
        connects: std::mem::take(&mut t.connects),
    };
    let loads: &dyn Loads = match &roles.table {
        Some(l) => l,
        None => &edit_loads,
    };
    let mut traced = craft_kernel::try_map(&t.trees, |_, &ti| Ok(retrace(rec, ti, &view, loads)))
        .map_err(kernel)?
        .into_iter()
        .collect::<Result<Vec<Traced>, Drop>>()?;
    roles.settle(&mut traced, t.roles)?;
    let mut trees: Vec<Arc<Tree>> = rec.trees().to_vec();
    for (&ti, new) in t.trees.iter().zip(traced) {
        same_gates(rec, cx.after, &trees[ti as usize], &new.tree)?;
        trees[ti as usize] = Arc::new(new.tree);
    }
    let after = rec
        .replace_trees(trees)
        .map_err(|e| (DropReason::Edit, format!("the trees {e}")))?;
    if ways.iter().any(|&p| after.find(Obj::Pin(p)).is_none()) {
        roles.no_sink_leads(&after)?;
    }
    Ok(after)
}

/// The hook: see the module documentation.
pub(crate) fn absorb(rec: &ClockTreeRecord, cx: &CommitCx<'_>) -> Absorbed {
    if !rec.is_live() || rec.trees().is_empty() {
        return Absorbed::Keep;
    }
    let mut t = touched(rec, cx);
    let ways = if t.roles {
        Vec::new()
    } else {
        new_ways(rec, cx.after, &t.connects)
    };
    if !t.all && t.trees.is_empty() && ways.is_empty() {
        return Absorbed::Keep;
    }
    if t.all {
        t.trees = (0..u32::try_from(rec.trees().len()).unwrap_or(NONE)).collect();
    }
    match follow(rec, cx, t, &ways) {
        Ok(r) if r == *rec => Absorbed::Keep,
        Ok(r) => Absorbed::Replace(Arc::new(r), Vec::new()),
        Err((why, msg)) => dropped(rec, why, &msg),
    }
}
